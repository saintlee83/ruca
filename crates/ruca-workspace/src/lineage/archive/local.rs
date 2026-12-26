//! Owner-only checkout reclamation and restoration. Catalog transitions bracket Git operations.
//! Every public directory is published exclusively; the staging registration remains recoverable.
use super::*;
use crate::{
    Catalog, ProjectKind, Store, canonical_path, git, index::scoped::root, invalid, workspaces,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, DirBuilderExt, OpenOptions, OpenOptionsExt};
use std::{
    fs,
    io::{self, Write},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) mod grant;
mod restore;
mod storage;
use storage::*;
impl Store {
    /// Inspect only the selected record. Staging paths are shown to the owner for crash recovery.
    pub fn checkout_archive_status(
        &self,
        p: &Project,
        path: &Path,
    ) -> io::Result<serde_json::Value> {
        let path = normalize(path)?;
        check_project(self, p, &path)?;
        let r = snapshot(&self.catalog()?, p, &path)?;
        let phase = match r.phase {
            Phase::Archiving => "archiving",
            Phase::Archived => "archived",
            Phase::Restoring => "restoring",
            Phase::Restored => "restored",
        };
        Ok(
            serde_json::json!({"worktreeId":format!("{}::{}",p.runtime_id(),path.display()),"phase":phase,"path":path,"branch":r.branch,"archivedHead":r.head,"archivedAt":r.archived_at,"retiringPath":r.retiring,"restoreStage":r.stage.map(|s|s.path)}),
        )
    }

    pub fn archive_checkout(
        &self,
        p: &Project,
        path: &Path,
        expected: &str,
    ) -> io::Result<Workspace> {
        self.archive_checked(p, path, expected, None)
    }
    fn archive_checked(
        &self,
        p: &Project,
        path: &Path,
        expected: &str,
        approval: Option<&grant::Approval>,
    ) -> io::Result<Workspace> {
        let path = normalize(path)?;
        check_project(self, p, &path)?;
        let _git_mutation = if present(&path)? {
            Some(crate::index::activity::try_exclusive(
                self.profile_dir(),
                &path,
            )?)
        } else {
            None
        };
        let operation = self.change_catalog_if(|c| {
            if let Some(grant) = approval {
                grant.check(c)?;
            }
            if let Some(old) = c
                .checkout_archives
                .get(&p.path)
                .and_then(|rows| rows.get(&path))
                && old.phase != Phase::Restored
            {
                let old = snapshot(c, p, &path)?;
                if old.head != expected || old.phase == Phase::Restoring {
                    return Err(invalid(
                        "Review the recorded archive and HEAD before retrying",
                    ));
                }
                return Ok((old.operation, false));
            }
            crate::project_index(&c.projects, &p.path)?;
            let plan = self.removal(c, p, &path, Some(false))?;
            if !plan.removable || plan.workspace.head.as_deref() != Some(expected) {
                return Err(invalid(
                    "Archive refused; review the linked checkout, full HEAD and removal preview",
                ));
            }
            clean(&path)?;
            match super::super::branch::only_in_own_log(&p.path, &path, Some(expected))? {
                0 => (),
                n => return Err(invalid(super::super::only_logged(&path, n))),
            }
            let branch = plan
                .workspace
                .branch
                .ok_or_else(|| invalid("Expected an attached branch"))?;
            let operation = Uuid::new_v4();
            let base = canonical_path(self.profile_dir())?
                .join("worktree-archive-staging")
                .join(operation.to_string());
            let original = Checkout::read(&p.path, &path)?;
            let archived_instance = c
                .worktree_lineage
                .get(&p.path)
                .and_then(|tree| tree.bound_id(&path, &original));
            let record = Record {
                operation,
                original_admin: admin_name(p, &path)?,
                retiring: base.join("retiring"),
                primary: Checkout::read(&p.path, &p.path)?,
                original,
                archived_instance,
                branch,
                head: expected.into(),
                archived_at: archive_time()?,
                was_hidden: c
                    .archived
                    .get(&p.path)
                    .is_some_and(|rows| rows.contains(&path)),
                phase: Phase::Archiving,
                stage: None,
            };
            let operation = record.operation;
            save(c, p, &path, record);
            c.set_archived(&p.path, &path, true);
            Ok((operation, true))
        })?;
        let result = self.change_catalog_if(|c| {
            if let Some(grant) = approval {
                grant.check(c)?;
            }
            let mut r = snapshot(c, p, &path)?;
            if r.head != expected || r.operation != operation {
                return Err(invalid("The approved archive changed"));
            }
            match r.phase {
                Phase::Archived => return Ok((r.row(&path), false)),
                Phase::Archiving => (),
                _ => return Err(invalid("Another checkout operation is active")),
            }
            self.reclaim(c, p, &r, &path)?;
            if let Some(grant) = approval {
                grant.check(c)?;
            }
            let row = r.row(&path);
            r.phase = Phase::Archived;
            save(c, p, &path, r);
            Ok((row, true))
        });
        if result.is_err() && present(&path)? {
            self.change_catalog_if(|c| {
                let Some(r) = c
                    .checkout_archives
                    .get(&p.path)
                    .and_then(|rows| rows.get(&path))
                else {
                    return Ok(((), false));
                };
                if r.operation != operation
                    || r.phase != Phase::Archiving
                    || Checkout::read(&p.path, &path).ok().as_ref() != Some(&r.original)
                {
                    return Ok(((), false));
                }
                let hidden = r.was_hidden;
                c.checkout_archives.get_mut(&p.path).unwrap().remove(&path);
                c.set_archived(&p.path, &path, hidden);
                Ok(((), true))
            })?;
        }
        result
    }

    fn reclaim(&self, c: &Catalog, p: &Project, r: &Record, path: &Path) -> io::Result<()> {
        use super::super::recovery::Part;
        let private = stage_directory(self.profile_dir(), r.operation, true)?;
        let parent = root(path.parent().unwrap())?;
        let leaf = path.file_name().unwrap();
        let own = |dir: &Dir| r.original.matches_dir(dir, Part::Working);
        if nullable(private.open_dir_nofollow("retiring"))?.is_none() {
            let source = nullable(parent.open_dir_nofollow(leaf))?;
            if source.as_ref().is_none_or(|d| !own(d).unwrap_or(false)) {
                // The process may have been killed after Git finished but before the catalog commit.
                // The old administration identity must also be gone.
                let marker =
                    crate::repo_hooks::read_single_config(&private, "approved-release", 128)?;
                if marker.as_deref() != Some(&r.head) {
                    return Err(invalid(
                        "The checkout disappeared before its removal was verified",
                    ));
                }
                let common = root(&p.path)?.open_dir_nofollow(".git")?;
                if let Some(admins) = nullable(common.open_dir_nofollow("worktrees"))?
                    && let Some(old) = nullable(admins.open_dir_nofollow(&r.original_admin))?
                    && r.original.matches_dir(&old, Part::Admin)?
                {
                    return Err(invalid(
                        "The original Git registration is still present but its checkout moved; inspect it",
                    ));
                }
                return Ok(());
            }
            let plan = self.removal(c, p, path, Some(false))?;
            if !plan.removable
                || plan.workspace.branch.as_ref() != Some(&r.branch)
                || plan.workspace.head.as_ref() != Some(&r.head)
                || Checkout::read(&p.path, path)? != r.original
            {
                return Err(invalid("The approved checkout changed before archive"));
            }
            clean(path)?;
            rustix::fs::renameat_with(
                &parent,
                leaf,
                &private,
                "retiring",
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(|e| match e {
                rustix::io::Errno::XDEV => invalid(
                    "The checkout is on another disk than Ruca's profile, where the archive is prepared. Hide it with worktree archive instead.",
                ),
                e => e.into(),
            })?;
            if !private
                .open_dir_nofollow("retiring")
                .is_ok_and(|d| own(&d).unwrap_or(false))
            {
                rustix::fs::renameat_with(&private,"retiring",&parent,leaf,rustix::fs::RenameFlags::NOREPLACE).map_err(|_|io::Error::other(format!("Another entry raced the archive; both original and retained locations must be inspected: {}",r.retiring.display())))?;
                return Err(invalid("The checkout was replaced during archive"));
            }
            sync_dir(&parent)?;
            sync_dir(&private)?;
        }
        let staged = private.open_dir_nofollow("retiring")?;
        if !own(&staged)? {
            return Err(invalid(
                "The retained checkout is a different physical directory",
            ));
        }
        let admins = root(&p.path)?
            .open_dir_nofollow(".git")?
            .open_dir_nofollow("worktrees")?;
        let admin = admins.open_dir_nofollow(&r.original_admin)?;
        if !r.original.matches_dir(&admin, Part::Admin)? {
            return Err(invalid("The original Git administration changed"));
        }
        repair_link(&admin, path, &r.retiring, true)?;
        let remove = (|| {
            if Checkout::read(&p.path, &r.retiring)? != r.original
                || workspace(p, &r.retiring)?.branch.as_ref() != Some(&r.branch)
                || branch_tip(p, r)? != r.head
            {
                return Err(invalid("The approved Git instance or HEAD changed"));
            }
            clean(&r.retiring)?;
            let marker = crate::repo_hooks::read_single_config(&private, "approved-release", 128)?;
            if let Some(marked_head) = marker {
                if marked_head != r.head {
                    return Err(invalid("Archive release journal changed"));
                }
            } else {
                let mut create = OpenOptions::new();
                create
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .follow(FollowSymlinks::No);
                let mut f = private.open_with("approved-release", &create)?;
                f.write_all(r.head.as_bytes())?;
                f.sync_all()?;
                sync_dir(&private)?;
            }
            // Nonforcing Git removal operates only on the pinned originally approved checkout
            // under an owner-private path. It can never delete an occupant of the public path.
            checked(
                command(&p.path)
                    .args(["worktree", "remove", "--"])
                    .arg(&r.retiring),
            )?;
            if present(&r.retiring)? {
                return Err(invalid("Git did not release the retained checkout"));
            }
            Ok(())
        })();
        if let Err(error) = remove {
            if !private
                .open_dir_nofollow("retiring")
                .is_ok_and(|d| own(&d).unwrap_or(false))
            {
                return Err(error);
            }
            // Git refused, for example because an owner holding the old directory open added a
            // file. Put this instance back only when its old name remains free.
            rustix::fs::renameat_with(
                &private,
                "retiring",
                &parent,
                leaf,
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(|_| {
                io::Error::other(format!(
                    "{error}; original bytes at {}, another occupant at {}",
                    r.retiring.display(),
                    path.display()
                ))
            })?;
            repair_link(&admin, &r.retiring, path, true)?;
            sync_dir(&private)?;
            sync_dir(&parent)?;
            return Err(error);
        }
        Ok(())
    }
}
