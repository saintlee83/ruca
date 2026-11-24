//! Create new files-backend local refs without executing Git hooks or resolving caller-supplied revisions.
use super::lockfile::GitLock;
use super::{Answer, BAD, DENIED, Fault, Grants, INVALID, Pinned, oid};
use cap_std::fs::Dir;
use orca_workspace::{
    Project, Store,
    hook_inspection::source::{branch_target, refs},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(crate) const BRANCH_EXISTS: Fault = ("git_branch_exists", "A local branch already exists");
const EXISTS: Fault = (
    "runtime_error",
    "A conflicting local ref or reflog already exists",
);
const BUSY: Fault = ("git_ref_locked", "Git's ref is locked by another operation");

pub(super) fn dir_id(d: &Dir) -> Result<Handle, Fault> {
    Handle::from_file(d.try_clone().map_err(|_| DENIED)?.into_std_file()).map_err(|_| DENIED)
}
fn absent(d: &Dir, name: &str) -> Result<(), Fault> {
    match d.symlink_metadata(name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(EXISTS),
        Err(_) => Err(DENIED),
    }
}
fn absent_ref(dir: &Dir, name: &str, repo: &git2::Repository) -> Result<(), Fault> {
    match dir.symlink_metadata(name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(m) if m.is_file() => {
            let raw = refs::ref_file(dir, name, 2048)
                .map_err(|_| DENIED)?
                .ok_or(DENIED)?;
            let raw = raw.trim_end();
            if oid(repo, raw).is_ok()
                || raw
                    .strip_prefix("ref: ")
                    .is_some_and(|r| r.starts_with("refs/") && git2::Reference::is_valid_name(r))
            {
                Err(BRANCH_EXISTS)
            } else {
                Err(EXISTS)
            }
        }
        Ok(_) => Err(EXISTS),
        Err(_) => Err(DENIED),
    }
}

pub(super) fn directory(
    root: &Dir,
    names: &[&str],
    create: bool,
    protected: &[Handle],
) -> Result<Dir, Fault> {
    let mut d = root.try_clone().map_err(|_| DENIED)?;
    for name in names {
        if protected.contains(&dir_id(&d)?) {
            return Err(DENIED);
        }
        d = match refs::subdir(&d, name).map_err(|_| DENIED)? {
            Some(child) => child,
            None if create => {
                absent(&d, &format!("{name}.lock")).map_err(|_| BUSY)?;
                match d.create_dir(name) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(_) => return Err(DENIED),
                }
                refs::subdir(&d, name).map_err(|_| DENIED)?.ok_or(DENIED)?
            }
            None => return Err(DENIED),
        };
    }
    if protected.contains(&dir_id(&d)?) {
        return Err(DENIED);
    }
    Ok(d)
}

fn packed_collision(common: &Dir, target: &str) -> Result<(), Fault> {
    let packed = refs::ref_file(common, "packed-refs", 4 * 1024 * 1024).map_err(|_| DENIED)?;
    let prefix = format!("{target}/");
    for line in packed
        .as_deref()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.starts_with(['#', '^']))
    {
        let (_, name) = line.split_once(' ').ok_or(BAD)?;
        if target == name {
            return Err(BRANCH_EXISTS);
        }
        if name.starts_with(&prefix)
            || target
                .strip_prefix(name)
                .is_some_and(|s| s.starts_with('/'))
        {
            return Err(EXISTS);
        }
    }
    Ok(())
}

pub(super) fn logs_enabled(repo: &git2::Repository) -> Result<bool, Fault> {
    let config = repo.config().map_err(|_| BAD)?;
    match config.get_string("extensions.refstorage") {
        Ok(s) if !s.eq_ignore_ascii_case("files") => return Err(BAD),
        Ok(_) => (),
        Err(e) if e.code() == git2::ErrorCode::NotFound => (),
        Err(_) => return Err(BAD),
    }
    match config.get_string("core.logallrefupdates") {
        Ok(s) if s.eq_ignore_ascii_case("always") => Ok(true),
        Ok(_) => config.get_bool("core.logallrefupdates").map_err(|_| BAD),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(!repo.is_bare()),
        Err(_) => Err(BAD),
    }
}

fn write_reflog(
    common: &Dir,
    parts: &[&str],
    leaf: &str,
    input: git2::Oid,
    target: git2::Oid,
    ready: impl Fn() -> Result<(), Fault>,
    protected: &[Handle],
) -> Result<(), Fault> {
    let mut log_parts = vec!["logs"];
    log_parts.extend_from_slice(parts);
    let dir = directory(common, &log_parts, true, protected)?;
    let id = dir_id(&dir)?;
    let zeros = "0".repeat(input.to_string().len());
    let prefix = format!("{zeros} {target} ruca <ruca@localhost> ");
    let suffix = format!(" +0000\tbranch: Created from {input}^{{commit}}\n");
    // Ref creation follows Git's reflog-before-ref ordering. A recovered stale
    // ref lock may leave our complete, matching first entry from the same attempt.
    // Never replace or remove an existing log (including one installed by a local writer).
    let old = refs::ref_file(&dir, leaf, 8192).map_err(|_| DENIED)?;
    if let Some(prior) = old {
        if prior
            .strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix(&suffix))
            .is_none_or(|time| time.parse::<u64>().is_err())
        {
            return Err(EXISTS);
        }
    } else {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| BAD)?
            .as_secs();
        crate::files::publish_new(
            &dir,
            leaf,
            |mut f| write!(f, "{prefix}{now}{suffix}"),
            || {
                ready()?;
                if dir_id(&directory(common, &log_parts, false, protected)?)? != id {
                    return Err(DENIED);
                }
                Ok(())
            },
        )?;
    }
    Ok(())
}

/// The selected checkout and its owning project registration are pinned independently.
pub(crate) struct BranchWrites {
    grants: Vec<(Pinned, Project, String)>,
    pub(super) protected: Vec<Handle>,
}
impl BranchWrites {
    pub(crate) fn open(
        store: &Store,
        paths: &[PathBuf],
        credentials: &[Option<&Path>],
    ) -> anyhow::Result<Self> {
        let shares = crate::shares::Shares::open(store, paths)?;
        let protected = crate::files::validate_edits(&shares.0, store, credentials)?;
        let mut grants = Vec::new();
        for pin in Grants::from_shares(store, shares)?.0 {
            let project = store.get(&pin.share.project)?;
            let epoch = store.grant_repo_settings(&project)?;
            grants.push((pin, project, epoch));
        }
        Ok(Self { grants, protected })
    }

    pub(super) fn get(
        &self,
        store: &Store,
        selector: &str,
    ) -> Result<(&Pinned, &Project, &str), Fault> {
        let (pin, project, epoch) = self
            .grants
            .iter()
            .find(|(g, _, _)| g.share.matches(selector))
            .ok_or(DENIED)?;
        if !store
            .repo_settings_grant_active(project, epoch)
            .map_err(|_| DENIED)?
        {
            return Err(DENIED);
        }
        Ok((pin, project, epoch))
    }

    pub(crate) fn create_branch(&self, store: &Store, params: &Value) -> Answer {
        let sel = params["worktree"].as_str().ok_or(INVALID)?;
        let (pin, project, epoch) = self
            .grants
            .iter()
            .find(|(g, _, _)| g.share.matches(sel))
            .ok_or(DENIED)?;
        let registered = || {
            if store
                .repo_settings_grant_active(project, epoch)
                .map_err(|_| DENIED)?
            {
                Ok(())
            } else {
                Err(DENIED)
            }
        };
        registered()?;
        pin.share.active(store)?;
        crate::files::check_root(&pin.share)?;
        let repo = pin.repository()?;
        let name = params["name"].as_str().ok_or(INVALID)?;
        let full = format!("refs/heads/{name}");
        if params.as_object().is_none_or(|p| p.len() != 3)
            || name.len() > 1024
            || name.split('/').count() > 30
            || matches!(name, "" | "HEAD" | "@")
            || name.starts_with('-')
            || name.contains(char::is_whitespace)
            || !name.split('/').all(crate::files::valid_edit_name)
            || !git2::Reference::is_valid_name(&full)
        {
            return Err(INVALID);
        }
        let input = oid(&repo, params["startPoint"].as_str().ok_or(INVALID)?)?;
        let target = branch_target(pin.hook_source(&repo)?, store.profile_dir(), input)
            .map_err(|_| INVALID)?;
        let logs = logs_enabled(&repo)?;
        let common = Dir::from_std_file(pin.common.as_file().try_clone().map_err(|_| DENIED)?);
        let mut parts: Vec<_> = full.split('/').collect();
        let leaf = parts.pop().ok_or(INVALID)?;
        let metadata = pin.share.project.join(".git");
        let target_path = metadata.join(&full);
        let log_path = metadata.join("logs").join(&full);
        let recheck = || {
            registered()?;
            pin.share.active(store)?;
            if store.list().map_err(|_| DENIED)?.iter().any(|p| {
                p.path.starts_with(&metadata)
                    && (target_path.starts_with(&p.path) || (logs && log_path.starts_with(&p.path)))
            }) {
                return Err(DENIED);
            }
            crate::files::check_root(&pin.share)?;
            pin.repository()?;
            packed_collision(&common, &full)
        };
        let _activity =
            orca_workspace::index::activity::begin_in(store.profile_dir(), &pin.share.path)
                .map_err(|_| BAD)?;
        recheck()?;
        let parent = directory(&common, &parts, true, &self.protected)?;
        let parent_id = dir_id(&parent)?;
        let lock = GitLock::acquire(&parent, format!("{leaf}.lock"), BUSY)?;
        let ready = || {
            recheck()?;
            if !lock.owns_name().unwrap_or(false)
                || dir_id(&directory(&common, &parts, false, &self.protected)?)? != parent_id
            {
                return Err(BUSY);
            }
            absent_ref(&parent, leaf, &repo)
        };
        ready()?;
        let publish = crate::files::publish_new(
            &parent,
            leaf,
            |mut f| writeln!(f, "{target}"),
            || {
                ready()?;
                if logs {
                    write_reflog(&common, &parts, leaf, input, target, ready, &self.protected)?;
                }
                ready()
            },
        );
        if let Err(e) = publish {
            return Err(if e.0 == "already_exists" { EXISTS } else { e });
        }
        Ok(json!({"outcome":"landed","branch":name,"commitId":input.to_string()}))
    }
}
