//! Source, Git administration and profile must identify the same owner-approved incarnation.
//! Both directories survive removal. Reads and renames use pinned handles.
use super::{
    Answer, BAD, DENIED, Fault, INVALID,
    branch_create::{BranchWrites, directory},
    branch_switch::{current, guard, pointer, run, view::View},
};
use crate::shares::guard_wsl;
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use ruca_workspace::{
    Store,
    hook_inspection::source::checkout::CheckoutObjects,
    lineage::{Checkout, recovery::Recovery},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::Mutex,
};

const BUSY: Fault = (
    "worktree_remove_busy",
    "The checkout has changed, is in use, pinned, locked, nested or has dependent workspaces",
);
const DIRTY: Fault = (
    "worktree_remove_dirty",
    "The checkout or index has local changes or ignored files",
);
const RECOVER: Fault = (
    "worktree_remove_unverified",
    "Check the owner removal-recovery record for this instance and inspect its paths",
);
pub(crate) struct Grant {
    writes: BranchWrites,
    recovery: Recovery,
    head: String,
    branch: String,
    id: String,
    removed: Mutex<bool>,
}
fn read_index(admin: &Dir, mut copy: impl Write) -> Result<ring::digest::Digest, Fault> {
    let mut file = crate::files::single_regular(admin, "index", false)?;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut total = 0usize;
    let mut buf = [0; 64 * 1024];
    loop {
        let count = file.read(&mut buf).map_err(|_| BUSY)?;
        if count == 0 {
            return Ok(hash.finish());
        }
        total += count;
        if total > 64 * 1024 * 1024 {
            return Err(BUSY);
        }
        hash.update(&buf[..count]);
        copy.write_all(&buf[..count]).map_err(|_| BUSY)?;
    }
}
impl Grant {
    pub fn open(
        store: &Store,
        fields: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        if fields.is_empty() {
            return Ok(None);
        }
        let [path, head, id] = fields else {
            anyhow::bail!("Choose one managed checkout, full HEAD and published instance UUID")
        };
        let supplied_path = std::path::absolute(path)?;
        guard_wsl(&supplied_path).map_err(|(_, s)| anyhow::anyhow!(s))?;
        let path = ruca_workspace::canonical_path(&supplied_path)?;
        let uuid = uuid::Uuid::parse_str(id)?;
        let writes = BranchWrites::open(store, std::slice::from_ref(&supplied_path), credentials)?;
        let (pin, p, epoch) = writes
            .get(
                store,
                path.to_str().context("Expected a UTF-8 managed checkout")?,
            )
            .map_err(|(_, s)| anyhow::anyhow!(s))?;
        ensure!(
            store.manages_worktree(p, &path)? && path != p.path,
            "Choose a direct managed linked checkout"
        );
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                fs::metadata(&path)?.dev() == fs::metadata(store.profile_dir())?.dev(),
                "The checkout is on another disk than the host profile, which has to keep its recovery copy"
            );
        }
        let (w, nested) = pin
            .share
            .active(store)
            .map_err(|(_, s)| anyhow::anyhow!(s))?;
        ensure!(
            !w.is_main && nested.is_empty() && w.head.as_ref() == Some(head),
            "Expected the current full HEAD of a linked checkout without nested registrations"
        );
        let r = store
            .published_caller_parent(&path)?
            .context("Publish this checkout identity before granting removal")?;
        ensure!(
            uuid.to_string() == *id && r.instance_id == *id,
            "Choose the current published checkout instance UUID"
        );
        let repo = pin.repository().map_err(|(_, s)| anyhow::anyhow!(s))?;
        let branch = w
            .branch
            .clone()
            .context("Choose an attached Git checkout")?;
        let admin = repo
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .context("Expected a Git worktree admin name")?;
        let recovery = Recovery::new(
            p,
            &path,
            admin,
            uuid,
            epoch.to_owned(),
            &w,
            Checkout::read(&p.path, &path)?,
        )?;
        Ok(Some(Self {
            writes,
            recovery,
            head: head.clone(),
            branch,
            id: id.clone(),
            removed: Mutex::new(false),
        }))
    }
    pub fn remove(&self, store: &Store, mut params: Value) -> Answer {
        let fields = params.as_object_mut().ok_or(INVALID)?;
        let key = fields
            .remove("worktree")
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or(INVALID)?;
        if fields
            .remove("hostId")
            .is_some_and(|v| v.as_str() != Some("local"))
        {
            return Err(DENIED);
        }
        for name in [
            "force",
            "runHooks",
            "deleteBranch",
            "allowFailedArchiveHook",
            "allowUnverifiedPtyStop",
        ] {
            if fields
                .remove(name)
                .is_some_and(|v| v.as_bool() != Some(false))
            {
                return Err(INVALID);
            }
        }
        if fields
            .remove("waitForBackgroundRemoval")
            .is_some_and(|v| !v.is_boolean())
            || !fields.is_empty()
        {
            return Err(INVALID);
        }
        let (pin, project, registration) = self.writes.get(store, &key)?;
        let mut completed = self.removed.lock().map_err(|_| BUSY)?;
        let result = || json!({"removed":true,"preservedBranch":{"branchName":self.branch,"head":self.head},"rucaRecovery":{"instanceId":self.id,"filesRetained":true}});
        if *completed {
            return Ok(result());
        }
        let _mutation =
            ruca_workspace::index::activity::try_exclusive(store.profile_dir(), &pin.share.path)
                .map_err(|_| BUSY)?;
        guard(store, pin, project, registration, &self.writes.protected)?;
        let repo = pin.repository()?;
        let common = Dir::from_std_file(pin.common.as_file().try_clone().map_err(|_| DENIED)?);
        let admin = pin.admin_dir()?;
        let head = super::oid(&repo, &self.head)?;
        let full = format!("refs/heads/{}", self.branch);
        let mut ref_parts: Vec<_> = full.split('/').collect();
        ref_parts.pop().ok_or(BAD)?;
        let reference = directory(&common, &ref_parts, false, &self.writes.protected)?;
        let locks = self
            .recovery
            .acquire_git_locks(store, &reference, &admin)
            .map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock => BUSY,
                _ => RECOVER,
            })?;
        let stable = || -> Result<(), Fault> {
            if current(&admin)? != self.branch
                || pointer(&repo, &common, &full)? != head
                || !locks.owns_names().unwrap_or(false)
            {
                return Err(BUSY);
            }
            Ok(())
        };
        stable()?;
        let objects =
            CheckoutObjects::for_new_worktree(pin.hook_source(&repo)?, store.profile_dir(), head)
                .map_err(|_| BUSY)?;
        let view = View::open(pin, &repo, store, [(&full, head), (&full, head)])?;
        let empty_index = view.path().join("index");
        let original_index = read_index(
            &admin,
            fs::File::create_new(&empty_index).map_err(|_| BUSY)?,
        )?;
        let staged = git2::Index::open_ext(&empty_index, repo.object_format()).map_err(|_| BUSY)?;
        if staged.has_conflicts()
            || staged.iter().any(|e| {
                e.flags_extended != 0 || git2::IndexEntryFlag::from_bits_retain(e.flags).is_valid()
            })
        {
            return Err(DIRTY);
        }
        drop(staged);
        let command = || view.command(objects.path());
        if !run(
            command(),
            &[
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "HEAD",
                "--",
            ],
            false,
        )?
        .0
        {
            return Err(DIRTY);
        }
        let fault = std::cell::Cell::new(BUSY);
        let sessions = ruca_sessions::Store::at(store.profile_dir()).map_err(|_| BUSY)?;
        sessions
            .with_starts_paused(|| {
                if ruca_sessions::activity::checkout_busy(
                    store.profile_dir(),
                    &pin.share.session_cwd,
                )? {
                    return Err(io::Error::other("Checkout has an active terminal"));
                }
                self.recovery.detach(store, Some(&locks), || {
                    let answer = (|| -> Result<(), Fault> {
                        stable()?;
                        if read_index(&admin, io::sink())?.as_ref() != original_index.as_ref() {
                            return Err(DIRTY);
                        }
                        // Start each scan without previously cached stat timestamps.
                        fs::remove_file(&empty_index).map_err(|_| BUSY)?;
                        if !run(command(), &["read-tree", "HEAD"], false)?.0 {
                            return Err(BUSY);
                        }

                        let (ok, changed) = run(
                            command(),
                            &[
                                "status",
                                "--porcelain=v1",
                                "-z",
                                "--ignored",
                                "--untracked-files=all",
                                "--ignore-submodules=none",
                            ],
                            true,
                        )?;
                        if !ok {
                            return Err(BUSY);
                        }
                        if changed {
                            return Err(DIRTY);
                        }
                        Ok(())
                    })();
                    answer.map_err(|v| {
                        fault.set(v);
                        io::Error::other(v.1)
                    })
                })
            })
            .map_err(|_| {
                if self.recovery.describe(store).is_ok_and(|v| {
                    v["retainedCheckoutPresent"] == true || v["retainedGitDirectoryPresent"] == true
                }) {
                    RECOVER
                } else {
                    fault.get()
                }
            })?;
        *completed = true;
        Ok(result())
    }
}
