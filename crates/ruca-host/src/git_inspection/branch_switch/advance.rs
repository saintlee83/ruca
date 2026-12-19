//! Advance a checked-out local branch to a reviewed origin tip. A fast-forward
//! uses a local tracking ref. Pull also needs an independent exact fetch grant.
use super::{
    BAD, BUSY, BranchWrites, DENIED, Dir, Fault, GitLock, INVALID, Oid, Pinned, Repository, Store,
    current, directory, io, pointer, valid_name,
};
use crate::git_inspection::{Answer, fetch, oid, source_links::direct_origin};
use anyhow::{Result, ensure};
use same_file::Handle;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const CHANGED: Fault = (
    "git_advance_changed",
    "Review the selected branch, origin and both commits again",
);
pub(super) struct Plan {
    pub branch: String,
    pub old: Oid,
    pub new: Oid,
    origin: String,
}
pub(crate) struct Approvals {
    writes: BranchWrites,
    plans: BTreeMap<PathBuf, Plan>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    worktree: String,
    push_target: Target,
    expected_head: String,
    target_head: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    remote_name: String,
    branch_name: String,
}
impl Approvals {
    pub(crate) fn open(
        store: &Store,
        paths: &[PathBuf],
        approvals: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            paths.len() <= 32 && approvals.len() == paths.len() * 4,
            "Select at most 32 exact Git updates"
        );
        let writes = BranchWrites::open(store, paths, credentials)?;
        let mut plans = BTreeMap::new();
        for row in approvals.chunks_exact(4) {
            let branch = &row[1];
            ensure!(
                valid_name(branch)
                    && branch.is_ascii()
                    && !branch.eq_ignore_ascii_case("HEAD")
                    && branch.len() + "refs/remotes/origin/".len() <= 1024
                    && branch.split('/').count() <= 29,
                "Choose an ordinary local branch with a matching origin branch"
            );
            let (pin, _, _) = writes
                .get(store, &row[0])
                .map_err(|_| anyhow::anyhow!("Select an active Git checkout"))?;
            let plan = Plan::capture(pin, branch, &row[2], &row[3]).map_err(|_| {
                anyhow::anyhow!("Review the checked-out branch, direct origin and both commit IDs")
            })?;
            ensure!(
                plans.insert(pin.share.path.clone(), plan).is_none(),
                "Choose one Git advance per worktree"
            );
        }
        Ok(Self { writes, plans })
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.plans.is_empty()
    }
    pub(crate) fn query(
        &self,
        store: &Store,
        params: Value,
        fetch: Option<&fetch::Grants>,
    ) -> Answer {
        if !self.enabled() {
            return Err(DENIED);
        }
        let req: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let (pin, _, _) = self.writes.get(store, &req.worktree)?;
        let spec = self.plans.get(&pin.share.path).ok_or(DENIED)?;
        if req.push_target.remote_name != "origin"
            || req.push_target.branch_name != spec.branch
            || req.expected_head != spec.old.to_string()
            || req.target_head != spec.new.to_string()
        {
            return Err(DENIED);
        }
        if let Some(sources) = fetch {
            pin.share.active(store)?;
            let repo = pin.repository()?;
            let common = pin.common_dir()?;
            spec.verify(&repo, &common)?;
            if current(&pin.admin_dir()?)? != spec.branch {
                return Err(CHANGED);
            }
            let old = pointer(&repo, &common, &format!("refs/heads/{}", spec.branch))?;
            if old != spec.old && old != spec.new {
                return Err(CHANGED);
            }
            sources.fetch_expected(store, &pin.share.project, &spec.branch, spec.new)?;
        }
        self.writes
            .transition(store, &req.worktree, &spec.branch, Some(spec))
    }
}
impl Plan {
    fn capture(pin: &Pinned, branch: &str, old: &str, new: &str) -> Result<Self, Fault> {
        let repo = pin.repository()?;
        let old = oid(&repo, old)?;
        let new = oid(&repo, new)?;
        let common = pin.common_dir()?;
        let origin = direct_origin(&repo, &common)?
            .filter(|v| !v.trim().is_empty())
            .ok_or(DENIED)?;
        let local = pointer(&repo, &common, &format!("refs/heads/{branch}"))?;
        if current(&pin.admin_dir()?)? != branch
            || old == new
            || old.is_zero()
            || new.is_zero()
            || (local != old && local != new)
        {
            return Err(CHANGED);
        }
        Ok(Self {
            branch: branch.to_owned(),
            old,
            new,
            origin,
        })
    }
    pub(super) fn verify(&self, repo: &Repository, common: &Dir) -> Result<(), Fault> {
        if direct_origin(repo, common)?.as_ref() != Some(&self.origin) || repo.is_shallow() {
            return Err(CHANGED);
        }
        Ok(())
    }
}

impl super::Update for Plan {
    fn old(&self) -> Oid {
        self.old
    }
    fn new_tip(&self) -> Oid {
        self.new
    }
    fn tracking_ref(&self) -> Option<String> {
        Some(format!("refs/remotes/origin/{}", self.branch))
    }
    fn verify(&self, _pin: &Pinned, repo: &Repository, common: &Dir) -> Result<(), Fault> {
        self.verify(repo, common)
    }
    fn snapshot(
        &self,
        pin: &Pinned,
        repo: &Repository,
        profile: &Path,
    ) -> Result<super::CheckoutObjects, Fault> {
        if !repo
            .graph_descendant_of(self.new, self.old)
            .map_err(|_| CHANGED)?
        {
            return Err((
                "git_advance_diverged",
                "The reviewed target is not a descendant of the current branch",
            ));
        }
        super::CheckoutObjects::open(pin.hook_source(repo)?, profile, [self.old, self.new])
            .map_err(|_| super::LOCAL)
    }
    fn reflog(&self) -> Result<String, Fault> {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| BAD)?
            .as_secs();
        Ok(format!(
            "{} {} ruca <ruca@localhost> {time} +0000\tmerge origin/{}: Fast-forward\n",
            self.old, self.new, self.branch
        ))
    }
}

/// Stage the branch log separately from this checkout's HEAD log. Existing
/// logs must be preserved even when creation of new logs has been disabled.
pub(super) fn log_dir(
    common: &Dir,
    parts: &[&str],
    leaf: &str,
    enabled: bool,
    protected: &[Handle],
) -> Result<Option<Dir>, Fault> {
    if !enabled {
        let mut d = common.try_clone().map_err(|_| BAD)?;
        for name in parts {
            let Some(child) = ruca_workspace::hook_inspection::source::refs::subdir(&d, name)
                .map_err(|_| DENIED)?
            else {
                return Ok(None);
            };
            d = child;
        }
        match d.symlink_metadata(leaf) {
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(DENIED),
        }
    }
    directory(common, parts, true, protected).map(Some)
}
pub(super) fn stage_log<'a>(dir: &'a Dir, leaf: &str) -> Result<GitLock<'a>, Fault> {
    let lock = GitLock::acquire(dir, format!("{leaf}.lock"), BUSY)?;
    match dir.symlink_metadata(leaf) {
        Ok(_) => super::copy_original(
            dir,
            leaf,
            lock.file.try_clone().map_err(|_| BAD)?,
            &lock,
            16 * 1024 * 1024,
        )?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(DENIED),
    }
    Ok(lock)
}
pub(super) fn append(log: &mut GitLock<'_>, line: &str) -> Result<(), Fault> {
    log.file
        .write_all(line.as_bytes())
        .and_then(|_| log.file.sync_all())
        .map_err(|_| BAD)
}
