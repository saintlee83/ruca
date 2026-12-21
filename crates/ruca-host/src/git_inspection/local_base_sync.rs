//! One owner-approved local-only base change with a persistent backup and
//! one Undo. Nothing is checked out and neither operation performs a fetch.
mod checkout;
mod receipt;
mod transaction;

use super::{
    Answer, BAD, DENIED, Fault, INVALID, Pinned, branch_create::BranchWrites,
    branch_switch::valid_name, lockfile::GitLock, oid,
};
use anyhow::{Result, ensure};
use cap_std::fs::Dir;
use checkout::Dirs;
use git2::{Oid, Repository};
use receipt::{Journal, Lease, Phase, Receipt};
use ruca_workspace::{
    Store,
    hook_inspection::source::{branch_target, refs},
    lineage::Checkout,
    local_base::{Request, backup_candidates},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

const BUSY: Fault = (
    "busy",
    "A Git writer or another host is using the selected operation",
);
const INELIGIBLE: Fault = (
    "not_eligible",
    "Choose a complete local Git repository with the approved direct refs",
);
const CHANGED: Fault = ("changed", "Review the checkout and both tips again");
const CHECKED_OUT: Fault = ("checked_out", "A worktree is using this branch");
const UNVERIFIABLE: Fault = (
    "unverifiable",
    "Cannot verify the original checkout and its Git references",
);

fn failed(error: Fault) -> Value {
    let reason = match error {
        BUSY | INELIGIBLE | CHANGED | CHECKED_OUT | UNVERIFIABLE => error.0,
        _ => "error",
    };
    json!({"status":"failed","reason":reason})
}
fn hash(bytes: &[u8]) -> [u8; 32] {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .try_into()
        .unwrap()
}

struct Plan {
    writes: BranchWrites,
    request: Request,
    tracking: String,
    operation: String,
    repo_id: String,
    checkout: Checkout,
    anchor: (String, Oid),
    config: [u8; 32],
    journal: Journal,
    git: transaction::Git,
    mutation: Mutex<()>,
}
pub(crate) struct Grants(Option<Plan>);

#[derive(PartialEq, Eq, Clone, Copy)]
enum Action {
    Sync,
    Status,
    Undo,
}

impl Grants {
    pub(crate) fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
        owner: &str,
    ) -> Result<Self> {
        if args.is_empty() {
            return Ok(Self(None));
        }
        ensure!(
            cfg!(any(target_os = "macos", target_os = "linux")),
            "Local base sync requires a supported local files-ref host"
        );
        let [path, branch, local, remote, tracking, operation] = args else {
            anyhow::bail!(
                "Approve one worktree, local branch, two full commit IDs, tracking ref and operation ID"
            )
        };
        ensure!(
            valid_name(branch)
                && !branch.eq_ignore_ascii_case("HEAD")
                && branch.len() <= 160
                && branch
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                && *tracking == format!("refs/remotes/origin/{branch}")
                && ruca_remote::local_base_sync::valid_operation_id(operation)
                && !owner.is_empty(),
            "Choose one ordinary branch and its matching origin tracking ref, and a unique operation ID"
        );
        let writes = BranchWrites::open(store, &[PathBuf::from(path)], credentials)?;
        let (pin, project, generation) = writes
            .get(store, path)
            .map_err(|_| anyhow::anyhow!("Select an active Git worktree by absolute path"))?;
        let checkout = Checkout::read(&project.path, &pin.share.path)?;
        let capture = || -> Result<_, Fault> {
            let repo = pin.repository()?;
            let common = pin.common_dir()?;
            let config = checkout::config(&repo, &common)?;
            let old = oid(&repo, local)?;
            let new = oid(&repo, remote)?;
            if old.is_zero()
                || new.is_zero()
                || old == new
                || old.to_string() != *local
                || new.to_string() != *remote
            {
                return Err(INELIGIBLE);
            }
            for id in [old, new] {
                if branch_target(pin.hook_source(&repo)?, store.profile_dir(), id)
                    .map_err(|_| INELIGIBLE)?
                    != id
                {
                    return Err(INELIGIBLE);
                }
            }
            // A tip already reachable from the remote has no local-only commit.
            if repo.graph_descendant_of(new, old).map_err(|_| INELIGIBLE)? {
                return Err(INELIGIBLE);
            }
            let current =
                super::branch_switch::pointer(&repo, &common, &format!("refs/heads/{branch}"))?;
            if (current != old && current != new)
                || super::branch_switch::pointer(&repo, &common, tracking)? != new
            {
                return Err(CHANGED);
            }
            let anchor = checkout::anchor(pin, &repo, &common)?;
            Dirs::open(&common, &writes.protected)?;
            let git = transaction::Git::open(store, &pin.share.path)?;
            Ok((config, anchor, git))
        };
        let (config, anchor, git) = capture().map_err(|(_, msg)| anyhow::anyhow!("{msg}"))?;
        let repo_id = project.runtime_id();
        let binding = hash(&serde_json::to_vec(&(
            "runtime-owner",
            owner,
            generation,
            &repo_id,
            &pin.share.id,
            &checkout,
            &anchor.0,
            anchor.1.to_string(),
            config,
            branch,
            local,
            remote,
            tracking,
            operation,
        ))?);
        let journal = Journal::open(store, operation, binding)?;
        Ok(Self(Some(Plan {
            writes,
            checkout,
            config,
            anchor,
            repo_id,
            journal,
            git,
            mutation: Mutex::new(()),
            request: Request {
                branch: branch.clone(),
                local_oid: local.clone(),
                remote_oid: remote.clone(),
            },
            tracking: tracking.clone(),
            operation: operation.clone(),
        })))
    }

    pub(crate) fn query(&self, store: &Store, method: &str, p: &Value) -> Answer {
        let plan = self.0.as_ref().ok_or(DENIED)?;
        let map = p.as_object().ok_or(INVALID)?;
        let get = |key: &str| map.get(key).and_then(Value::as_str).ok_or(INVALID);
        let action = match method {
            "git.syncLocalBaseBranch" if map.len() == 7 => Action::Sync,
            "git.localBaseBranchSyncStatus" if map.len() == 3 => Action::Status,
            "git.undoLocalBaseBranchSync" if map.len() == 3 => Action::Undo,
            _ => return Err(INVALID),
        };
        if get("repoId")? != plan.repo_id || get("operationId")? != plan.operation {
            return Err(DENIED);
        }
        if action == Action::Sync
            && (get("localBranch")? != plan.request.branch
                || get("localOid")? != plan.request.local_oid
                || get("remoteOid")? != plan.request.remote_oid
                || get("remoteTrackingRef")? != plan.tracking)
        {
            return Err(DENIED);
        }
        let (pin, project, generation) = plan.writes.get(store, get("worktree")?)?;
        let _grant = store
            .hold_repo_settings_grant(project, generation)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        pin.share.active(store)?;
        match plan.execute(store, pin, action) {
            Err(BUSY) if action == Action::Status => Ok(json!({"status":"running"})),
            Err(e) if e == DENIED => Err(e),
            Err(_) if action == Action::Status => Ok(json!({"status":"unknown"})),
            Err(e) => Ok(failed(e)),
            Ok(value) => Ok(value),
        }
    }
}

impl Plan {
    fn verify(&self, pin: &Pinned) -> Result<Repository, Fault> {
        if Checkout::read(&pin.share.project, &pin.share.path).map_err(|_| DENIED)? != self.checkout
        {
            return Err(DENIED);
        }
        let repo = pin.repository()?;
        let common = pin.common_dir()?;
        if checkout::anchor(pin, &repo, &common)? != self.anchor
            || checkout::config(&repo, &common)? != self.config
        {
            return Err(CHANGED);
        }
        Ok(repo)
    }

    fn execute(&self, store: &Store, pin: &Pinned, action: Action) -> Answer {
        // A duplicate Sync joins its first call. A status poll may still
        // observe the active inter-process lease without waiting for Git.
        let _join = (action != Action::Status)
            .then(|| self.mutation.lock().map_err(|_| BAD))
            .transpose()?;
        let lease = self.journal.lock()?;
        let repo = self.verify(pin)?;
        let common = pin.common_dir()?;
        let previous = lease.read()?;
        if let Some(reason) = lease.refusal()? {
            if previous.is_some() {
                return Err(DENIED);
            }
            return if action == Action::Undo {
                Err(INELIGIBLE)
            } else {
                Ok(failed(reason))
            };
        }
        if let Some(mut record) = previous {
            if !backup_candidates(&self.request.branch).any(|s| s == record.backup) {
                return Err(DENIED);
            }
            self.reconcile(&lease, &repo, &common, &mut record)?;
            match action {
                Action::Status => return Ok(sync_result(&record)),
                Action::Sync if matches!(record.phase, Phase::Prepared | Phase::Synced) => {
                    return Ok(sync_result(&record));
                }
                Action::Undo if record.phase == Phase::Synced => {
                    if !self.witnessed(&repo, &common, &record, false)? {
                        return Err(CHANGED);
                    }
                    record.phase = Phase::Restoring;
                    return self.change(store, pin, &lease, &common, record);
                }
                _ => return Err(INELIGIBLE),
            }
        }
        match action {
            Action::Status => Ok(json!({"status":"unknown"})),
            Action::Undo => Err(INELIGIBLE),
            Action::Sync => {
                let outcome = Dirs::open(&common, &self.writes.protected)
                    .and_then(|dirs| dirs.candidate(&self.request.branch))
                    .and_then(|backup| {
                        self.change(store, pin, &lease, &common, lease.prepare(backup))
                    });
                if let Err(reason @ (CHECKED_OUT | CHANGED | INELIGIBLE | UNVERIFIABLE)) = outcome {
                    lease.refuse(reason)?;
                }
                outcome
            }
        }
    }

    fn change(
        &self,
        store: &Store,
        pin: &Pinned,
        lease: &Lease<'_>,
        common: &Dir,
        mut receipt: Receipt,
    ) -> Answer {
        let undo = receipt.phase == Phase::Restoring;
        let _active =
            ruca_workspace::index::activity::begin_in(store.profile_dir(), &pin.share.path)
                .map_err(|_| BUSY)?;
        let packed = GitLock::acquire(common, "packed-refs.lock".into(), BUSY)?;
        let mut dirs = Dirs::open(common, &self.writes.protected)?;
        // Keep the initiating workspace on its reviewed tip through commit.
        let mut anchor = vec!["refs", "heads"];
        anchor.extend(self.anchor.0.split('/'));
        let leaf = anchor.pop().ok_or(DENIED)?;
        let parent =
            super::branch_create::directory(common, &anchor, false, &self.writes.protected)?;
        let current = GitLock::acquire(&parent, format!("{leaf}.lock"), BUSY)?;
        let heads = dirs
            .admins
            .iter()
            .map(|d| GitLock::acquire(d, "HEAD.lock".into(), BUSY))
            .collect::<Result<Vec<_>, _>>()?;
        let ready = |dirs: &Dirs| -> Result<Repository, Fault> {
            let repo = self.verify(pin)?;
            if !packed.owns_name().unwrap_or(false)
                || !current.owns_name().unwrap_or(false)
                || heads.iter().any(|l| !l.owns_name().unwrap_or(false))
            {
                return Err(BUSY);
            }
            dirs.check(common, &self.writes.protected)?;
            dirs.validate(&repo, common, self, &receipt.backup, undo)?;
            if undo && !self.witnessed(&repo, common, &receipt, false)? {
                return Err(CHANGED);
            }
            Ok(repo)
        };
        let mut repo = ready(&dirs)?;
        // A packed tracking ref may have no loose directory. Only create
        // its lock location after verifying both tips under the Git locks.
        if dirs.origin.is_none() {
            dirs.origin = Some(Dirs::create_origin(common, &self.writes.protected)?);
            repo = ready(&dirs)?;
        }
        let mut sent = false;
        let result = transaction::write(store, &repo, self, &dirs, &receipt, undo, || {
            ready(&dirs)?;
            lease.save(&receipt)?;
            sent = true;
            ready(&dirs)?;
            Ok(())
        });
        if !sent {
            result?;
            return Err(BAD);
        }
        // Even a lost final Git reply is resolved by both live refs and our
        // exact nonce in the two reflogs. Never issue another write to find out.
        if self.verify(pin).is_err() || self.reconcile(lease, &repo, common, &mut receipt).is_err()
        {
            return Ok(uncertain(&receipt));
        }
        Ok(sync_result(&receipt))
    }

    fn witnessed(
        &self,
        repo: &Repository,
        common: &Dir,
        receipt: &Receipt,
        undo: bool,
    ) -> Result<bool, Fault> {
        let r = &self.request;
        let heads = refs::Refs::open(repo.object_format(), common.try_clone().map_err(|_| BAD)?)
            .map_err(|_| DENIED)?;
        let dirs = Dirs::open(common, &self.writes.protected)?;
        let target = if undo { &r.local_oid } else { &r.remote_oid };
        let from = if undo { &r.remote_oid } else { &r.local_oid };
        let check = |name: &str, old: &str, new: &str, restore: bool| -> Result<bool, Fault> {
            if heads
                .read(&format!("refs/heads/{name}"))
                .map_err(|_| DENIED)?
                .as_deref()
                != Some(new)
            {
                return Ok(false);
            }
            let text = refs::ref_file(&dirs.logs, name, 8 * 1024 * 1024)
                .map_err(|_| DENIED)?
                .unwrap_or_default();
            Ok(text.lines().next_back().is_some_and(|line| {
                line.starts_with(&format!("{old} {new} "))
                    && line.ends_with(&format!("\t{}", transaction::label(receipt, restore)))
            }))
        };
        Ok(check(&r.branch, from, target, undo)?
            && check(
                &receipt.backup,
                &"0".repeat(r.local_oid.len()),
                &r.local_oid,
                false,
            )?)
    }

    fn reconcile(
        &self,
        lease: &Lease<'_>,
        repo: &Repository,
        common: &Dir,
        receipt: &mut Receipt,
    ) -> Result<(), Fault> {
        let undo = match receipt.phase {
            Phase::Prepared => false,
            Phase::Restoring => true,
            _ => return Ok(()),
        };
        if self.witnessed(repo, common, receipt, undo)? {
            if undo {
                receipt.phase = Phase::Restored;
            } else {
                let dirs = Dirs::open(common, &self.writes.protected)?;
                receipt.checked_out_after = match dirs.free(repo, common, self, &receipt.backup) {
                    Ok(()) => false,
                    Err(CHECKED_OUT) => true,
                    Err(e) => return Err(e),
                };
                receipt.phase = Phase::Synced;
            }
            lease.save(receipt)?;
        }
        Ok(())
    }
}

fn uncertain(r: &Receipt) -> Value {
    json!({"status":"uncertain","backupBranch":r.backup})
}
fn sync_result(r: &Receipt) -> Value {
    match r.phase {
        Phase::Prepared | Phase::Restoring => uncertain(r),
        Phase::Restored => json!({"status":"restored","backupBranch":r.backup}),
        Phase::Synced => {
            let mut result = json!({"status":"synced","backupBranch":r.backup});
            if r.checked_out_after {
                result["checkedOutAfter"] = true.into();
            }
            result
        }
    }
}
