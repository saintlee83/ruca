//! Ordinary hosted reviews on a registered local checkout.
use super::{
    Layer,
    branch::BranchIdentity,
    scoped::Grant,
    single::{BranchState, Hints},
};
use crate::{Project, Store, Workspace, canonical_path, invalid};
use git2::{BranchType, Repository, StatusOptions};
use serde_json::Value;
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

fn repo(path: &Path) -> io::Result<Repository> {
    let r = Repository::open_ext(
        path,
        git2::RepositoryOpenFlags::NO_SEARCH,
        std::iter::empty::<&Path>(),
    )
    .map_err(io::Error::other)?;
    if r.workdir().map(canonical_path).transpose()?.as_deref() != Some(path) {
        return Err(invalid("Select a registered checkout root"));
    }
    Ok(r)
}
fn origin(r: &Repository) -> io::Result<String> {
    let remote = r.find_remote("origin").map_err(io::Error::other)?;
    remote
        .url()
        .map(str::to_owned)
        .map_err(|_| invalid("The checkout has no direct origin URL"))
}
/// Public GitHub and GitLab retain their existing owner command response shape.
pub fn uses_registered_creation(store: &Store, p: &Project, w: &Workspace) -> io::Result<bool> {
    let raw = origin(&repo(&w.path)?)?;
    if crate::index::hosted::parse(&raw)
        .is_some_and(|(host, _)| matches!(host, "github.com" | "gitlab.com"))
    {
        return Ok(false);
    }
    Grant::for_reviews(store, p, &raw, false)?;
    Ok(true)
}
fn name(raw: &str) -> io::Result<&str> {
    if raw.is_empty()
        || raw.len() > 1024
        || raw.starts_with('-')
        || raw.starts_with("refs/")
        || !git2::Reference::is_valid_name(&format!("refs/heads/{raw}"))
    {
        Err(invalid("Invalid branch name"))
    } else {
        Ok(raw)
    }
}
fn snapshot(p: &Project, w: &Workspace, base: Option<&str>) -> io::Result<(String, BranchState)> {
    let primary = repo(&p.path)?;
    let r = repo(&w.path)?;
    if canonical_path(primary.commondir())? != canonical_path(r.commondir())? {
        return Err(invalid("Selected worktree belongs to another repository"));
    }
    let remote = origin(&r)?;
    let head = r.head().map_err(io::Error::other)?;
    let branch = head
        .name()
        .map_err(io::Error::other)?
        .strip_prefix("refs/heads/")
        .unwrap_or("HEAD");
    let local = head.peel_to_commit().map_err(io::Error::other)?.id();
    let tip = |name: &str| -> io::Result<Option<git2::Oid>> {
        match r.find_reference(&format!("refs/remotes/origin/{name}")) {
            Ok(v) => v
                .peel_to_commit()
                .map(|v| Some(v.id()))
                .map_err(io::Error::other),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(io::Error::other(e)),
        }
    };
    let default = if let Some(b) = base {
        Some(name(b.strip_prefix("origin/").unwrap_or(b))?.to_owned())
    } else {
        let mut current = None;
        if let Ok(s) = r.find_reference("refs/remotes/origin/HEAD")
            && let Some(b) = s
                .symbolic_target()
                .map_err(io::Error::other)?
                .and_then(|v| v.strip_prefix("refs/remotes/origin/"))
            && tip(name(b)?)?.is_some()
        {
            current = Some(b.to_owned());
        }
        for b in ["main", "master"] {
            if current.is_none() && tip(b)?.is_some() {
                current = Some(b.to_owned())
            }
        }
        current
    };
    let upstream = r
        .find_branch(branch, BranchType::Local)
        .and_then(|v| v.upstream())
        .is_ok_and(|v| {
            v.get()
                .name()
                .is_ok_and(|n| n == format!("refs/remotes/origin/{branch}"))
        });
    let tracked = tip(branch)?;
    let (ahead, behind) = match tracked {
        Some(oid) if upstream && oid != local => {
            r.graph_ahead_behind(local, oid).map_err(io::Error::other)?
        }
        _ => (0, 0),
    };
    let dirty = !r
        .statuses(Some(
            StatusOptions::new()
                .include_untracked(true)
                .update_index(false),
        ))
        .map_err(io::Error::other)?
        .is_empty();
    Ok((
        remote,
        BranchState {
            name: branch.into(),
            head_oid: Some(local.to_string()),
            base_oid: default
                .as_deref()
                .map(tip)
                .transpose()?
                .flatten()
                .map(|o| o.to_string()),
            default_base_ref: base
                .map(str::to_owned)
                .or_else(|| default.as_ref().map(|b| format!("origin/{b}"))),
            base: default,
            upstream: upstream && tracked.is_some(),
            ahead: ahead != 0,
            behind: behind != 0,
            dirty: Some(dirty),
        },
    ))
}
pub enum Action {
    ForBranch { linked: Option<u64> },
    Eligibility { linked: Option<u64> },
    Create(Layer),
}
pub fn review(
    store: &Store,
    p: &Project,
    w: &Workspace,
    base: Option<&str>,
    action: Action,
    registered: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    registered()?;
    let (origin, state) = snapshot(p, w, base)?;
    let write = matches!(action, Action::Create(_));
    let mut scope = Grant::for_reviews(store, p, &origin, write)?;
    let id = scope.repository_id()?;
    scope.pin_numeric(id);
    let deadline = Instant::now() + Duration::from_secs(90);
    let guard = || -> io::Result<()> {
        registered()?;
        let (present, now) = snapshot(p, w, base)?;
        if Instant::now() > deadline
            || present != origin
            || now != state
            || !scope.same(&Grant::for_reviews(store, p, &present, write)?)
        {
            return Err(invalid("Selected checkout, account or branch changed"));
        }
        Ok(())
    };
    guard()?;
    let result = match action {
        Action::Eligibility { linked } => scope.eligibility(
            id,
            &state,
            &Hints {
                linked,
                fallback: None,
            },
            true,
        ),
        Action::ForBranch { linked } => scope.branch_review(
            &BranchIdentity {
                source: &scope,
                source_id: id,
                target_id: id,
                name: &state.name,
                oid: state.head_oid.as_deref().unwrap_or(""),
                deadline,
            },
            &Hints {
                linked,
                fallback: None,
            },
        )?,
        Action::Create(layer) => {
            if layer.head != state.name
                || layer.title.trim().is_empty()
                || layer.title.len() > 4096
                || layer.body.len() > 65536
            {
                return Err(invalid(
                    "Choose the current head and a bounded review title and body",
                ));
            }
            scope.create_review(
                id,
                &state,
                layer,
                guard,
                |_| Ok(()),
                |url| store.count_created_review(url),
            )?
        }
    };
    guard()?;
    Ok(result)
}
