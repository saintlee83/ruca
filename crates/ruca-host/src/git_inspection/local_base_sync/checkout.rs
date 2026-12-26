//! Ref ownership is checked in the primary checkout and every linked
//! administration directory, including detached rebases and prunable entries.
use super::{BAD, CHANGED, CHECKED_OUT, DENIED, Fault, INELIGIBLE, Plan, UNVERIFIABLE};
use crate::git_inspection::{
    Pinned,
    branch_create::{dir_id, directory},
    branch_switch::{current, pointer},
    oid,
};
use cap_std::fs::Dir;
use git2::{Oid, Repository};
use ruca_workspace::{
    hook_inspection::source::refs::{self, Refs},
    local_base::backup_candidates,
};
use same_file::Handle;
use std::collections::BTreeSet;

pub(super) fn config(repo: &Repository, common: &Dir) -> Result<[u8; 32], Fault> {
    let local = refs::ref_file(common, "config", 1024 * 1024)
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    let cfg = repo.config().map_err(|_| INELIGIBLE)?;
    for key in [
        "core.sharedrepository",
        "extensions.worktreeconfig",
        "extensions.partialclone",
        "extensions.refstorage",
    ] {
        match cfg.get_string(key) {
            Ok(value) if key == "extensions.refstorage" && value.eq_ignore_ascii_case("files") => {}
            Ok(value)
                if matches!(key, "core.sharedrepository" | "extensions.worktreeconfig")
                    && matches!(value.as_str(), "false" | "0") => {}
            Err(e) if e.code() == git2::ErrorCode::NotFound => (),
            _ => return Err(INELIGIBLE),
        }
    }
    if repo.is_shallow()
        || repo.is_bare()
        || !crate::git_inspection::branch_create::logs_enabled(repo)?
        || refs::ref_file(common, "shallow", 1024)
            .map_err(|_| INELIGIBLE)?
            .is_some()
    {
        return Err(INELIGIBLE);
    }
    if let Some(info) = refs::subdir(common, "info").map_err(|_| DENIED)?
        && refs::ref_file(&info, "grafts", 1024)
            .map_err(|_| INELIGIBLE)?
            .is_some()
    {
        return Err(INELIGIBLE);
    }
    Ok(super::hash(local.as_bytes()))
}

fn admins(common: &Dir) -> Result<Vec<Dir>, Fault> {
    let mut all = vec![common.try_clone().map_err(|_| BAD)?];
    if let Some(dir) = refs::subdir(common, "worktrees").map_err(|_| UNVERIFIABLE)? {
        for item in dir.entries().map_err(|_| UNVERIFIABLE)? {
            if all.len() >= 128 {
                return Err(UNVERIFIABLE);
            }
            let name = item
                .map_err(|_| UNVERIFIABLE)?
                .file_name()
                .into_string()
                .map_err(|_| UNVERIFIABLE)?;
            all.push(
                refs::subdir(&dir, &name)
                    .map_err(|_| UNVERIFIABLE)?
                    .ok_or(UNVERIFIABLE)?,
            );
        }
    }
    Ok(all)
}

fn free(
    repo: &Repository,
    common: &Dir,
    dirs: &[Dir],
    branch: &str,
    backup: &str,
) -> Result<(), Fault> {
    let refs = Refs::open(repo.object_format(), common.try_clone().map_err(|_| BAD)?)
        .map_err(|_| UNVERIFIABLE)?;
    let owns = |name: &str| {
        let name = name.trim();
        let short = name.strip_prefix("refs/heads/").unwrap_or(name);
        short.eq_ignore_ascii_case(branch) || short.eq_ignore_ascii_case(backup)
    };
    for dir in dirs {
        let head = refs::ref_file(dir, "HEAD", 2048)
            .map_err(|_| UNVERIFIABLE)?
            .ok_or(UNVERIFIABLE)?;
        let mut next = head.trim_end().to_owned();
        for _ in 0..10 {
            let Some(name) = next.strip_prefix("ref: ") else {
                break;
            };
            if owns(name) {
                return Err(CHECKED_OUT);
            }
            if !name.starts_with("refs/heads/") {
                return Err(UNVERIFIABLE);
            }
            next = refs
                .read(name)
                .map_err(|_| UNVERIFIABLE)?
                .ok_or(UNVERIFIABLE)?;
        }
        oid(repo, &next).map_err(|_| UNVERIFIABLE)?;
        if refs::ref_file(dir, "BISECT_START", 2048)
            .map_err(|_| UNVERIFIABLE)?
            .is_some_and(|s| owns(&s))
        {
            return Err(CHECKED_OUT);
        }
        for folder in ["rebase-merge", "rebase-apply"] {
            if let Some(rebase) = refs::subdir(dir, folder).map_err(|_| UNVERIFIABLE)?
                // A `git am` stays on its branch, which HEAD names, and holds no other.
                && refs::ref_file(&rebase, "applying", 2048)
                    .map_err(|_| UNVERIFIABLE)?
                    .is_none()
            {
                let head = refs::ref_file(&rebase, "head-name", 2048)
                    .map_err(|_| UNVERIFIABLE)?
                    .ok_or(UNVERIFIABLE)?;
                let updated = refs::ref_file(&rebase, "update-refs", 1024 * 1024)
                    .map_err(|_| UNVERIFIABLE)?
                    .unwrap_or_default();
                if owns(&head) || updated.lines().any(owns) {
                    return Err(CHECKED_OUT);
                }
            }
        }
    }
    Ok(())
}

pub(super) struct Dirs {
    pub admins: Vec<Dir>,
    pub heads: Dir,
    pub origin: Option<Dir>,
    pub logs: Dir,
    pub packed: String,
}

fn names(dir: &Dir) -> Result<BTreeSet<String>, Fault> {
    let mut names = BTreeSet::new();
    for entry in dir.entries().map_err(|_| UNVERIFIABLE)? {
        if names.len() >= 16384 {
            return Err(INELIGIBLE);
        }
        let name = entry
            .map_err(|_| UNVERIFIABLE)?
            .file_name()
            .into_string()
            .map_err(|_| UNVERIFIABLE)?;
        names.insert(name);
    }
    Ok(names)
}

fn exact(dir: &Dir, name: &str) -> Result<(), Fault> {
    if names(dir)?
        .iter()
        .any(|s| s.eq_ignore_ascii_case(name) && s != name)
    {
        return Err(INELIGIBLE);
    }
    Ok(())
}

impl Dirs {
    // Observation is read-only: pack-refs can prune either parent of a
    // tracking ref. Only a missing directory, never a link or a file,
    // qualifies for later creation by an approved transaction.
    fn inspect_origin(common: &Dir, protected: &[Handle]) -> Result<Option<Dir>, Fault> {
        let mut dir = directory(common, &["refs"], false, protected)?;
        for name in ["remotes", "origin"] {
            let Some(child) = refs::subdir(&dir, name).map_err(|_| DENIED)? else {
                exact(&dir, name)?;
                return Ok(None);
            };
            if protected.contains(&dir_id(&child)?) {
                return Err(DENIED);
            }
            dir = child;
        }
        Ok(Some(dir))
    }

    pub(super) fn create_origin(common: &Dir, protected: &[Handle]) -> Result<Dir, Fault> {
        directory(common, &["refs", "remotes", "origin"], true, protected).map_err(|e| {
            if e.0 == "git_ref_locked" {
                super::BUSY
            } else {
                e
            }
        })
    }

    pub(super) fn origin(&self) -> Result<&Dir, Fault> {
        self.origin.as_ref().ok_or(CHANGED)
    }

    pub(super) fn open(common: &Dir, protected: &[Handle]) -> Result<Self, Fault> {
        Ok(Self {
            heads: directory(common, &["refs", "heads"], false, protected)?,
            origin: Self::inspect_origin(common, protected)?,
            logs: directory(common, &["logs", "refs", "heads"], false, protected)?,
            admins: admins(common)?,
            packed: refs::ref_file(common, "packed-refs", 4 * 1024 * 1024)
                .map_err(|_| DENIED)?
                .unwrap_or_default(),
        })
    }
    pub(super) fn check(&self, common: &Dir, protected: &[Handle]) -> Result<(), Fault> {
        let now = Self::open(common, protected)?;
        if now.packed != self.packed
            || now.admins.len() != self.admins.len()
            || dir_id(&now.heads)? != dir_id(&self.heads)?
            || now.origin.as_ref().map(dir_id).transpose()?
                != self.origin.as_ref().map(dir_id).transpose()?
            || dir_id(&now.logs)? != dir_id(&self.logs)?
        {
            return Err(CHANGED);
        }
        let original = self
            .admins
            .iter()
            .map(dir_id)
            .collect::<Result<Vec<_>, _>>()?;
        for admin in now.admins {
            if !original.contains(&dir_id(&admin)?) {
                return Err(CHANGED);
            }
        }
        Ok(())
    }
    pub(super) fn candidate(&self, branch: &str) -> Result<String, Fault> {
        let mut used = names(&self.heads)?
            .into_iter()
            .chain(names(&self.logs)?)
            .map(|s| s.to_lowercase())
            .collect::<BTreeSet<_>>();
        for line in self.packed.lines().filter(|s| !s.starts_with(['#', '^'])) {
            let (_, name) = line.split_once(' ').ok_or(UNVERIFIABLE)?;
            if let Some(short) = name.strip_prefix("refs/heads/") {
                used.insert(short.split('/').next().ok_or(UNVERIFIABLE)?.to_lowercase());
            }
        }
        backup_candidates(branch)
            .find(|s| !used.contains(&s.to_lowercase()))
            .ok_or(INELIGIBLE)
    }
    pub(super) fn free(
        &self,
        repo: &Repository,
        common: &Dir,
        plan: &Plan,
        backup: &str,
    ) -> Result<(), Fault> {
        free(repo, common, &self.admins, &plan.request.branch, backup)
    }
    pub(super) fn validate(
        &self,
        repo: &Repository,
        common: &Dir,
        plan: &Plan,
        backup: &str,
        undo: bool,
    ) -> Result<(), Fault> {
        let branch = &plan.request.branch;
        let checked_names = [
            format!("refs/heads/{branch}"),
            format!("refs/heads/{backup}"),
            plan.tracking.clone(),
        ];
        for line in self.packed.lines().filter(|s| !s.starts_with(['#', '^'])) {
            let (_, name) = line.split_once(' ').ok_or(UNVERIFIABLE)?;
            if name.starts_with("refs/replace/")
                || checked_names
                    .iter()
                    .any(|expected| name.eq_ignore_ascii_case(expected) && name != expected)
            {
                return Err(INELIGIBLE);
            }
        }
        for dir in [&self.heads, &self.logs]
            .into_iter()
            .chain(self.origin.as_ref())
        {
            exact(dir, branch)?;
        }
        let refs = Refs::open(repo.object_format(), common.try_clone().map_err(|_| BAD)?)
            .map_err(|_| UNVERIFIABLE)?;
        let tip = |name: &str| refs.read(name).map_err(|_| UNVERIFIABLE);
        let expected = if undo {
            &plan.request.remote_oid
        } else {
            &plan.request.local_oid
        };
        if tip(&format!("refs/heads/{branch}"))?.as_deref() != Some(expected.as_str()) {
            return Err(CHANGED);
        }
        if tip(&plan.tracking)?.as_deref() != Some(plan.request.remote_oid.as_str()) {
            return Err(INELIGIBLE);
        }
        if undo {
            if tip(&format!("refs/heads/{backup}"))?.as_deref()
                != Some(plan.request.local_oid.as_str())
            {
                return Err(CHANGED);
            }
        } else if self.candidate(branch)? != backup {
            return Err(CHANGED);
        }
        for leaf in [branch.as_str(), backup] {
            let text = refs::ref_file(&self.logs, leaf, 8 * 1024 * 1024).map_err(|_| DENIED)?;
            if text
                .as_ref()
                .is_some_and(|s| !s.is_empty() && !s.ends_with('\n'))
            {
                return Err(UNVERIFIABLE);
            }
        }
        self.free(repo, common, plan, backup)
    }
}

pub(super) fn anchor(
    pin: &Pinned,
    repo: &Repository,
    common: &Dir,
) -> Result<(String, Oid), Fault> {
    let branch = current(&pin.admin_dir()?)?;
    let head = pointer(repo, common, &format!("refs/heads/{branch}"))?;
    Ok((branch, head))
}
