use crate::{
    catalog::repo_matches,
    files,
    git_inspection::{Pinned, source_links::direct_origin},
    shares::{DENIED, Fault, INVALID, Shares},
};
use anyhow::{Result, ensure};
use git2::{Oid, Reference, Repository};
use ruca_workspace::{
    Project, ProjectKind, Store,
    hook_inspection::source::refs::{Refs, ref_file},
    index::stack::{
        Pair,
        batch::{
            Layer, RepoId,
            scoped::{Grant, failure},
        },
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) mod branch;
mod single;
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Access {
    Stack,
    Create,
    Preview,
    Branch,
}
pub(super) struct Grants(Vec<Target>);
struct Target {
    access: Access,
    pin: Pinned,
    project: Project,
    generation: String,
    auth: Grant,
    remote_id: RepoId,
    slot: tokio::sync::Semaphore,
    branch_cache: branch::Cache,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    repo: String,
    worktree: Option<String>,
    provider: String,
    base: String,
    head: Option<String>,
    title: String,
    body: Option<String>,
    draft: Option<bool>,
    use_template: Option<bool>,
}
fn binding(
    store: &Store,
    project: &Project,
    pin: &Pinned,
    repo: &Repository,
    access: Access,
) -> Result<Grant, Fault> {
    let url = direct_origin(repo, &pin.common_dir()?)?.ok_or(DENIED)?;
    match access {
        Access::Stack => Grant::pin(store, project, &url),
        Access::Create | Access::Preview | Access::Branch => {
            Grant::for_reviews(store, project, &url, access == Access::Create)
        }
    }
    .map_err(|_| DENIED)
}
impl Target {
    fn actual(&self, store: &Store) -> Result<Repository, Fault> {
        if !store
            .repo_settings_grant_active(&self.project, &self.generation)
            .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        self.pin.share.active(store)?;
        files::check_root(&self.pin.share)?;
        let repo = self.pin.repository()?;
        if !self.auth.same(&binding(
            store,
            &self.project,
            &self.pin,
            &repo,
            self.access,
        )?) {
            return Err(DENIED);
        }
        Ok(repo)
    }
}
impl Grants {
    pub(super) async fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        Self::open_with(store, paths, credentials, Access::Stack).await
    }
    pub(super) async fn open_with(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
        access: Access,
    ) -> Result<Self> {
        ensure!(
            paths.len() <= 32,
            "Approve up to 32 individual checkouts per hosted review grant"
        );
        let shares = Shares::open(store, paths)?;
        files::validate_edits(&shares.0, store, credentials)?;
        let mut targets = Vec::new();
        for share in shares.0 {
            let project = store.get(&share.project)?;
            ensure!(
                access != Access::Branch || share.path == project.path,
                "Grant hosted branch details on a registered primary checkout"
            );
            ensure!(
                project.kind == ProjectKind::Git,
                "Choose a registered Git worktree"
            );
            ensure!(
                !targets
                    .iter()
                    .any(|t: &Target| t.pin.share.path == share.path),
                "This checkout is already enabled for this review grant"
            );
            let pin = Pinned::open(share)?;
            let repo = pin
                .repository()
                .map_err(|_| anyhow::anyhow!("Could not verify registered Git storage"))?;
            let auth = binding(store, &project, &pin, &repo, access).map_err(|_| {
                anyhow::anyhow!(
                    "Choose a direct origin matching the selected provider account and requested review grant"
                )
            })?;
            let (mut auth, id) =
                tokio::task::spawn_blocking(move || auth.repository_id().map(|id| (auth, id)))
                    .await??;
            auth.pin_numeric(id);
            let generation = store.grant_repo_settings(&project)?;
            targets.push(Target {
                access,
                branch_cache: Default::default(),
                pin,
                auth,
                project,
                generation,
                remote_id: id,
                slot: tokio::sync::Semaphore::new(1),
            });
        }
        Ok(Self(targets))
    }
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    fn target(&self, repo: &str, worktree: Option<&str>) -> Result<&Target, Fault> {
        let mut matches = self.0.iter().filter(|t| {
            repo_matches(&t.project, repo)
                && worktree.map_or(t.pin.share.path == t.project.path, |w| {
                    t.pin.share.matches(w)
                })
        });
        let target = matches.next().ok_or(DENIED)?;
        if matches.next().is_some() {
            return Err(DENIED);
        }
        Ok(target)
    }
    pub(super) fn create(&self, store: &Store, params: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let input: Input = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
        if input.repo.is_empty()
            || input.repo.len() > 4096
            || input
                .worktree
                .as_ref()
                .is_some_and(|w| w.is_empty() || w.len() > 4096)
            || input.provider.len() > 32
            || input.title.trim().is_empty()
            || input.title.len() > 1024
            || input.title.chars().any(char::is_control)
            || input
                .body
                .as_ref()
                .is_some_and(|s| s.len() > 65536 || s.contains('\0'))
        {
            return Err(INVALID);
        }
        let target = self.target(&input.repo, input.worktree.as_deref())?;
        let _slot = target.slot.try_acquire().map_err(|_| {
            (
                "hosted_review_busy",
                "A review stack request is already in progress for this worktree",
            )
        })?;
        let repo = target.actual(store)?;
        if input.provider != "github" {
            return Ok(
                if matches!(
                    input.provider.as_str(),
                    "gitlab" | "gitea" | "bitbucket" | "azure-devops"
                ) {
                    failure("stack_github_only", "validation")
                } else {
                    json!({"ok":false,"code":"unsupported_provider","error":"Creating reviews for this provider is not supported yet.","reason":"provider_not_supported"})
                },
            );
        }
        let base = normalized(&input.base, true)?;
        let Some(head) = input.head.as_ref().filter(|h| !h.trim().is_empty()) else {
            return Ok(failure("stack_same_parent", "validation"));
        };
        let head = normalized(head, false)?;
        if base.to_lowercase() == head.to_lowercase() {
            return Ok(failure("stack_same_parent", "validation"));
        }
        let identity = match local_pair(&target.pin, &repo, &base, &head)? {
            Ok(ids) => ids,
            Err(reason) => {
                let mut v = failure(reason, "validation");
                if reason == "base_not_on_remote" {
                    v["base"] = json!(base);
                }
                return Ok(v);
            }
        };
        let pair = Pair {
            provider: "github.com",
            repository: target.auth.slug().into(),
            base,
            head: head.clone(),
            base_oid: identity.0.to_string(),
            head_oid: identity.1.to_string(),
            commits_ahead: 0,
            commits_behind: 0,
            branches_published: true,
        };
        let use_template = input.use_template.unwrap_or(false);
        let layer = Layer {
            head,
            title: input.title,
            body: input.body.unwrap_or_default(),
            draft: input.draft.unwrap_or(false),
        };
        let deadline = Instant::now() + Duration::from_secs(90);
        let check = || -> Result<(), Fault> {
            if Instant::now() >= deadline {
                return Err((
                    "hosted_review_timeout",
                    "The review request reached its deadline",
                ));
            }
            let repo = target.actual(store)?;
            if local_pair(&target.pin, &repo, &pair.base, &pair.head)? != Ok(identity) {
                return Err(("branch_changed", "The checked-out published branch changed"));
            }
            Ok(())
        };
        let as_io = |e: Fault| io::Error::other(e.1);
        let response = target.auth.add_child(
            &pair,
            target.remote_id,
            None,
            layer,
            || check().map_err(as_io),
            |layer| {
                check().map_err(as_io)?;
                let (_, nested) = target.pin.share.active(store).map_err(as_io)?;
                if !nested.is_empty() {
                    return Ok(Some("branch_status_unverified"));
                }
                let repo = target.actual(store).map_err(as_io)?;
                if let Some(reason) = dirty(&repo)? {
                    return Ok(Some(reason));
                }
                if use_template && layer.body.trim().is_empty() {
                    let git = target.pin.hook_source(&repo).map_err(as_io)?;
                    layer.body = ruca_workspace::hook_inspection::source::review_template(
                        git,
                        store.profile_dir(),
                        identity.1,
                    )?;
                }
                check().map_err(as_io)?;
                Ok(None)
            },
            |url| store.count_created_review(url),
        );
        // A revoked checkout/account must not reveal an in-flight response.
        target.actual(store)?;
        match response {
            Ok(v) => Ok(v),
            Err(_) if check().is_err() => Ok(failure("branch_changed", "validation")),
            Err(_) => Err((
                "hosted_review_unavailable",
                "Could not verify the hosted review request",
            )),
        }
    }
}
fn normalized(s: &str, base: bool) -> Result<String, Fault> {
    let raw = s.trim();
    let mut name = raw.strip_prefix("refs/heads/").unwrap_or(raw);
    if let Some(rest) = name.strip_prefix("refs/remotes/") {
        name = rest.strip_prefix("origin/").ok_or(INVALID)?;
    }
    if base {
        name = name
            .strip_prefix("origin/")
            .or_else(|| name.strip_prefix("upstream/"))
            .unwrap_or(name);
    }
    if name.is_empty()
        || matches!(name, "HEAD" | "@")
        || name.starts_with(['-', '.'])
        || name.starts_with("refs/")
        || name.len() > 1000
        || name.split('/').count() > 28
        || name.chars().any(char::is_whitespace)
        || !Reference::is_valid_name(&format!("refs/heads/{name}"))
    {
        return Err(INVALID);
    }
    Ok(name.to_owned())
}
type Tips = Result<(Oid, Oid), &'static str>;
fn local_pair(pin: &Pinned, repo: &Repository, base: &str, head: &str) -> Result<Tips, Fault> {
    let admin = pin.admin_dir()?;
    let current = ref_file(&admin, "HEAD", 2048)
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    let Some(branch) = current.trim_end().strip_prefix("ref: refs/heads/") else {
        return Ok(Err("detached_head"));
    };
    if branch != head {
        return Ok(Err("branch_changed"));
    }
    let refs = Refs::open(repo.object_format(), pin.common_dir()?).map_err(|_| DENIED)?;
    let tip = |name: &str| -> Result<Option<Oid>, Fault> {
        refs.read(name)
            .map_err(|_| DENIED)?
            .map(|s| refs.oid(&s).ok_or(DENIED))
            .transpose()
    };
    let Some(base_oid) = tip(&format!("refs/remotes/origin/{base}"))? else {
        return Ok(Err("base_not_on_remote"));
    };
    let Some(oid) = tip(&format!("refs/heads/{head}"))? else {
        return Ok(Err("branch_changed"));
    };
    if tip(&format!("refs/remotes/origin/{head}"))? != Some(oid) {
        return Ok(Err("needs_sync"));
    }
    if refs
        .read("refs/remotes/origin/HEAD")
        .map_err(|_| DENIED)?
        .as_deref()
        == Some(&format!("ref: refs/remotes/origin/{head}"))
    {
        return Ok(Err("default_branch"));
    }
    // A local tracking ref alone is not proof of the branch's configured upstream.
    if !crate::git_inspection::source_links::origin_upstream(repo, &pin.common_dir()?, head)? {
        return Ok(Err("no_upstream"));
    }
    Ok(Ok((base_oid, oid)))
}
fn dirty(repo: &Repository) -> io::Result<Option<&'static str>> {
    if repo.state() != git2::RepositoryState::Clean {
        return Ok(Some("dirty"));
    }
    let index = repo.index().map_err(io::Error::other)?;
    if index.len() > 200_000 || index.iter().any(|e| e.mode == 0o160000) {
        return Ok(Some("branch_status_unverified"));
    }
    let mut opt = git2::StatusOptions::new();
    opt.include_untracked(true)
        .recurse_untracked_dirs(false)
        .exclude_submodules(true)
        .update_index(false);
    let rows = repo.statuses(Some(&mut opt)).map_err(io::Error::other)?;
    Ok((!rows.is_empty()).then_some("dirty"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_names_and_the_approved_tracking_namespace_are_selected() {
        for name in [
            "기능/API",
            "refs/heads/기능/API",
            "refs/remotes/origin/기능/API",
        ] {
            assert_eq!(normalized(name, false).unwrap(), "기능/API");
        }
        assert_eq!(normalized("origin/기능/기초", true).unwrap(), "기능/기초");
        for name in [
            "",
            "HEAD",
            "refs/tags/outside",
            "refs/remotes/foreign/head",
            "--help",
            "../outside",
            "a@{1}",
            "name\nsecond",
        ] {
            assert!(normalized(name, false).is_err());
        }
    }
}
