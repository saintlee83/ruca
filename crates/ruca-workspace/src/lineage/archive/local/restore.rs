//! Recreate an archived branch in private staging and publish only the captured directory.
use super::*;
impl Store {
    pub fn restore_checkout(&self, p: &Project, path: &Path) -> io::Result<Workspace> {
        self.restore_checked(p, path, None)
    }
    pub(super) fn restore_checked(
        &self,
        p: &Project,
        path: &Path,
        approval: Option<&grant::Approval>,
    ) -> io::Result<Workspace> {
        let path = normalize(path)?;
        check_project(self, p, &path)?;
        // Record an exclusive empty staging directory before Git can put any bytes there.
        self.change_catalog_if(|c| {
            if let Some(grant) = approval {
                grant.check(c)?;
            }
            let mut r = snapshot(c, p, &path)?;
            match r.phase {
                Phase::Archiving => {
                    return Err(invalid(
                        "Finish the pending physical archive before restoring",
                    ));
                }
                Phase::Restoring | Phase::Restored => return Ok(((), false)),
                Phase::Archived => (),
            }
            safe_git(&p.path)?;
            branch_tip(p, &r)?;
            if present(&path)?
                || workspaces(p)?
                    .iter()
                    .any(|w| w.branch.as_ref() == Some(&r.branch))
            {
                return Err(invalid(
                    "The original path or the retained branch is already in use",
                ));
            }
            // A prior crash before this catalog commit can leave an unregistered empty folder.
            // Give a new restore attempt a fresh name and preserve any such orphan.
            r.operation = Uuid::new_v4();
            let parent = stage_directory(self.profile_dir(), r.operation, true)?;
            parent.create_dir("checkout")?;
            let candidate = parent.open_dir_nofollow("checkout")?;
            let stage_path = canonical_path(self.profile_dir())?
                .join("worktree-archive-staging")
                .join(r.operation.to_string())
                .join("checkout");
            r.stage = Some(Staging {
                path: stage_path,
                root: id(&candidate)?,
                checkout: None,
                admin_name: None,
            });
            r.phase = Phase::Restoring;
            save(c, p, &path, r);
            Ok(((), true))
        })?;
        self.change_catalog_if(|c| {
            if let Some(grant) = approval {
                grant.check(c)?;
            }
            let mut r = snapshot(c, p, &path)?;
            if r.phase == Phase::Restored || r.stage.as_ref().is_some_and(|s| s.checkout.is_some())
            {
                return Ok(((), false));
            }
            let head = branch_tip(p, &r)?;
            let stage = r
                .stage
                .as_mut()
                .ok_or_else(|| invalid("Missing restore stage"))?;
            let dir = stage_directory(self.profile_dir(), r.operation, false)?
                .open_dir_nofollow("checkout")?;
            if id(&dir)? != stage.root || present(&path)? {
                return Err(invalid("Restore source or destination changed"));
            }
            let rows = workspaces(p)?;
            if rows
                .iter()
                .any(|w| w.branch.as_ref() == Some(&r.branch) && w.path != stage.path)
            {
                return Err(invalid(
                    "Another registered checkout holds the archived branch",
                ));
            }
            // Only a stage from this exact owner operation may be adopted on retry.
            if !rows.iter().any(|w| w.path == stage.path) {
                if dir.entries()?.next().is_some() {
                    return Err(invalid(
                        "An incomplete restore stage contains files; inspect it before retrying",
                    ));
                }
                safe_git(&p.path)?;
                let mut add = command(&p.path);
                let _one_add = crate::index::activity::serialize_worktree_add(
                    self.profile_dir(),
                    &p.path,
                    &mut add,
                    None,
                )?;
                checked(
                    add.args(git::adding::workers(&p.path))
                        .args([
                            "worktree",
                            "add",
                            "--no-guess-remote",
                            "--lock",
                            "--reason",
                            &r.operation.to_string(),
                            "--",
                        ])
                        .arg(&stage.path)
                        .arg(&r.branch),
                )?;
            }
            let row = workspace(p, &stage.path)?;
            if row.branch.as_ref() != Some(&r.branch) || row.head.as_ref() != Some(&head) {
                return Err(invalid("The staging branch or HEAD changed"));
            }
            clean(&stage.path)?;
            let name = admin_name(p, &stage.path)?;
            let admin_dir = root(&git::git_folder(&p.path))?
                .open_dir_nofollow("worktrees")?
                .open_dir_nofollow(&name)?;
            if crate::repo_hooks::read_single_config(&admin_dir, "locked", 1024)?
                .as_deref()
                .map(str::trim_end)
                != Some(r.operation.to_string().as_str())
            {
                return Err(invalid("Git staging lock changed"));
            }
            stage.admin_name = Some(name);
            stage.checkout = Some(Checkout::read(&p.path, &stage.path)?);
            save(c, p, &path, r);
            Ok(((), true))
        })?;
        self.change_catalog_if(|c| {
            if let Some(grant) = approval {
                grant.check(c)?;
            }
            let mut r = snapshot(c, p, &path)?;
            let stage = r
                .stage
                .as_ref()
                .ok_or_else(|| invalid("Missing physical archive restore record"))?;
            let checkout = stage
                .checkout
                .as_ref()
                .ok_or_else(|| invalid("Original staging identity is unavailable"))?;
            if r.phase == Phase::Restored {
                if Checkout::read(&p.path, &path)? != *checkout {
                    return Err(invalid("The restored checkout was replaced"));
                }
                return Ok((workspace(p, &path)?, false));
            }
            if r.phase != Phase::Restoring {
                return Err(invalid("Physical restore is not active"));
            }
            let parent = root(path.parent().unwrap())?;
            let name = path.file_name().unwrap();
            let staged = stage_directory(self.profile_dir(), r.operation, false)?;
            let at_stage = nullable(staged.open_dir_nofollow("checkout"))?;
            let at_dest = nullable(parent.open_dir_nofollow(name))?;
            match (at_stage, at_dest) {
                (Some(dir), None) if id(&dir)? == stage.root => {
                    clean(&stage.path)?;
                    rustix::fs::renameat_with(
                        &staged,
                        "checkout",
                        &parent,
                        name,
                        rustix::fs::RenameFlags::NOREPLACE,
                    )?;
                    sync_dir(&staged)?;
                    sync_dir(&parent)?;
                }
                (None, Some(dir)) if id(&dir)? == stage.root => (),
                _ => {
                    return Err(invalid(
                        "Another entry occupies the original or staged path; both were preserved",
                    ));
                }
            }
            let dest = parent.open_dir_nofollow(name)?;
            if id(&dest)? != stage.root {
                return Err(invalid("Published restore directory was replaced"));
            }
            let admin = root(&git::git_folder(&p.path))?
                .open_dir_nofollow("worktrees")?
                .open_dir_nofollow(
                    stage
                        .admin_name
                        .as_ref()
                        .ok_or_else(|| invalid("Missing staging admin"))?,
                )?;
            if !checkout.matches_dir(&admin, crate::lineage::recovery::Part::Admin)? {
                return Err(invalid("Published Git administration directory changed"));
            }
            let marker = crate::repo_hooks::read_single_config(&admin, "locked", 1024)?;
            if marker
                .as_deref()
                .is_some_and(|x| x.trim_end() != r.operation.to_string())
            {
                return Err(invalid("Another writer locked the checkout"));
            }
            repair_link(&admin, &stage.path, &path, marker.is_some())?;
            if Checkout::read(&p.path, &path)? != *checkout {
                return Err(invalid("Restored Git checkout identity mismatch"));
            }
            let row = workspace(p, &path)?;
            if row.branch.as_ref() != Some(&r.branch)
                || approval.is_some_and(|g| row.head.as_ref() != Some(&g.head))
            {
                return Err(invalid("Restored branch changed"));
            }
            clean(&path)?;
            if marker.is_some() {
                checked(
                    command(&p.path)
                        .args(["worktree", "unlock", "--"])
                        .arg(&path),
                )?;
            }
            c.set_archived(&p.path, &path, false);
            if let Some(registry) = c.worktree_lineage.get_mut(&p.path) {
                registry.restore_node(&path, &r.original, checkout.clone());
            }
            r.phase = Phase::Restored;
            save(c, p, &path, r);
            Ok((row, true))
        })
    }
}
