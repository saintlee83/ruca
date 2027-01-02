//! One managed checkout is detached with two exclusive renames. A private record keeps both
//! locations and physical identities so an interrupted owner can restore without replacing data.
mod locks;
use super::*;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, DirBuilder, DirBuilderExt, OpenOptions, OpenOptionsExt};
pub use locks::GitLocks;
use serde::{Deserialize, Serialize};
use std::io::Write;
use uuid::Uuid;
#[derive(Clone, Copy)]
pub(super) enum Part {
    Working,
    Common,
    Admin,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Recovery {
    project: PathBuf,
    working: PathBuf,
    admin_name: String,
    instance: Uuid,
    registration: String,
    branch: String,
    head: String,
    checkout: Checkout,
}

fn private_child(parent: &Dir, name: &str, create: bool) -> io::Result<Dir> {
    if create {
        let mut b = DirBuilder::new();
        b.mode(0o700);
        match parent.create_dir_with(name, &b) {
            Ok(()) => sync_dir(parent)?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
    }
    let dir = parent.open_dir_nofollow(name)?;
    use std::os::unix::fs::MetadataExt;
    let current = dir.try_clone()?.into_std_file().metadata()?;
    if current.mode() & 0o077 != 0
        || current.uid() != parent.try_clone()?.into_std_file().metadata()?.uid()
    {
        return Err(invalid(
            "Recovery directories must be private and owner-controlled",
        ));
    }
    Ok(dir)
}
fn write_record(dir: &Dir, record: &Recovery) -> io::Result<()> {
    write_record_at(dir, record, false)
}
fn write_record_at(dir: &Dir, record: &Recovery, replace: bool) -> io::Result<()> {
    let file = format!(".record-{}", Uuid::new_v4());
    let mut opts = OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .mode(0o600)
        .follow(FollowSymlinks::No);
    let mut out = dir.open_with(&file, &opts)?;
    let result = (|| {
        serde_json::to_writer(&mut out, record)?;
        out.flush()?;
        out.sync_all()?;
        if replace {
            return dir.rename(&file, dir, "record.json");
        }
        match rustix::fs::renameat_with(
            dir,
            &file,
            dir,
            "record.json",
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Ok(()) => Ok(()),
            Err(rustix::io::Errno::EXIST) => Ok(()),
            Err(e) => Err(io::Error::from(e)),
        }
    })();
    let _ = dir.remove_file(&file);
    result
}
fn present(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
fn sync_dir(dir: &Dir) -> io::Result<()> {
    // cap-std can hold a Linux O_PATH directory. Reopen "." through that handle
    // with read access for fsync while keeping the exact same directory.
    use rustix::fs::{Mode, OFlags, fsync, openat};
    let readable = openat(
        dir,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(fsync(readable)?)
}
fn rename(source: &Dir, name: &str, to: &Dir, new: &str) -> io::Result<()> {
    Ok(rustix::fs::renameat_with(
        source,
        name,
        to,
        new,
        rustix::fs::RenameFlags::NOREPLACE,
    )?)
}
fn locate(pin: &Checkout, dir: &Dir, name: &str, part: Part) -> io::Result<bool> {
    match dir.open_dir_nofollow(name) {
        Ok(d) if pin.matches_dir(&d, part)? => Ok(true),
        Ok(_) => Err(invalid(
            "A different directory occupies a removal or recovery path",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
impl Recovery {
    /// The original name stays reserved even after a successful detach.
    pub(crate) fn working(&self) -> &Path {
        &self.working
    }

    pub fn new(
        p: &Project,
        working: &Path,
        admin_name: &str,
        instance: Uuid,
        registration: String,
        workspace: &Workspace,
        checkout: Checkout,
    ) -> io::Result<Self> {
        let branch = workspace
            .branch
            .clone()
            .ok_or_else(|| invalid("Choose an attached local branch"))?;
        let head = workspace
            .head
            .clone()
            .ok_or_else(|| invalid("Missing checkout commit"))?;
        if working != workspace.path
            || workspace.is_main
            || Path::new(admin_name).file_name() != Some(admin_name.as_ref())
        {
            return Err(invalid(
                "Choose one linked checkout with a known Git administration directory",
            ));
        }
        Ok(Self {
            project: p.path.clone(),
            working: working.to_owned(),
            admin_name: admin_name.to_owned(),
            instance,
            registration,
            branch,
            head,
            checkout,
        })
    }
    fn folder(&self, store: &Store, create: bool) -> io::Result<Dir> {
        let profile = crate::index::scoped::root(&crate::canonical_path(store.profile_dir())?)?;
        let root = private_child(&profile, "worktree-removals", create)?;
        private_child(&root, &self.instance.to_string(), create)
    }
    pub fn read(store: &Store, instance: Uuid) -> io::Result<Self> {
        let profile = crate::index::scoped::root(&crate::canonical_path(store.profile_dir())?)?;
        let root = private_child(&profile, "worktree-removals", false)?;
        let dir = private_child(&root, &instance.to_string(), false)?;
        let s = crate::repo_hooks::read_single_config(&dir, "record.json", 64 * 1024)?
            .ok_or_else(|| invalid("No saved removal record"))?;
        let item: Self = serde_json::from_str(&s)?;
        if item.instance != instance {
            return Err(invalid("Removal record identity mismatch"));
        }
        Ok(item)
    }
    fn stored(&self, c: &Catalog) -> bool {
        c.worktree_lineage
            .get(&self.project)
            .is_some_and(|r| r.owns(&self.working, &self.instance.to_string(), &self.checkout))
            && c.repo_settings
                .get(&self.project)
                .and_then(|settings| settings.sharing_registration.as_ref())
                == Some(&self.registration)
    }
    pub fn describe(&self, store: &Store) -> io::Result<serde_json::Value> {
        let saved = store
            .profile_dir()
            .join("worktree-removals")
            .join(self.instance.to_string())
            .join("checkout");
        let common = git::git_folder(&self.project);
        let original = common.join("worktrees").join(&self.admin_name);
        let lock_status = self.git_lock_status(store);
        let admin = common
            .join("ruca-removed-worktrees")
            .join(self.instance.to_string());
        Ok(
            serde_json::json!({"instanceId":self.instance,"originalCheckout":self.working,"originalGitDirectory":original,"retainedCheckout":saved,"retainedGitDirectory":admin,"branch":self.branch,"head":self.head,"gitLocks":lock_status,"catalogStillOwnsInstance":self.stored(&store.catalog()?),"checkoutPresent":present(&self.working)?,"retainedCheckoutPresent":present(&saved)?,"gitDirectoryPresent":present(&original)?,"retainedGitDirectoryPresent":present(&admin)?}),
        )
    }
    fn locations(&self, store: &Store, create: bool) -> io::Result<(Dir, Dir, Dir, Dir)> {
        let p = store.get(&self.project)?;
        if !store.manages_worktree(&p, &self.working)?
            || self.working.file_name().is_none()
            || Path::new(&self.admin_name).file_name() != Some(self.admin_name.as_ref())
        {
            return Err(invalid(
                "Removal record is outside the managed Git checkout namespace",
            ));
        }
        let working = crate::index::scoped::root(self.working.parent().unwrap())?;
        let common = self.common()?;
        let admins = common.open_dir_nofollow("worktrees")?;
        let retired = private_child(&common, "ruca-removed-worktrees", create)?;
        Ok((working, self.folder(store, create)?, admins, retired))
    }
    fn restore(&self, store: &Store) -> io::Result<()> {
        let (original, saved, admins, retired) = self.locations(store, false)?;
        let name = self
            .working
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("Invalid managed checkout name"))?;
        for (from, src, to, dst, part) in [
            (
                &retired,
                self.instance.to_string(),
                &admins,
                self.admin_name.as_str(),
                Part::Admin,
            ),
            (&saved, "checkout".into(), &original, name, Part::Working),
        ] {
            match (
                locate(&self.checkout, to, dst, part)?,
                locate(&self.checkout, from, &src, part)?,
            ) {
                (true, false) => (),
                (false, true) => {
                    self.move_directory(from, &src, to, dst, part)?;
                    if !locate(&self.checkout, to, dst, part)? {
                        return Err(invalid("Restored directory changed"));
                    }
                }
                _ => {
                    return Err(invalid(
                        "Expected exactly one original or retained directory; inspect recovery locations",
                    ));
                }
            }
        }
        Ok(())
    }
    /// Restore only an interrupted move whose original registration and instance still exist.
    pub fn restore_interrupted(&self, store: &Store) -> io::Result<()> {
        let _lease = self.lease(store)?;
        store.change_catalog_if(|c| {
            if !self.stored(c) {
                return Err(invalid(
                    "The catalog no longer owns this instance; inspect the retained copies",
                ));
            }
            self.restore(store)?;
            self.recover_git_locks(store)?;
            Ok(((), false))
        })
    }
    /// Pin Git/PTY guards outside this call. Recheck content through the retained worktree handle
    /// before forgetting metadata. A failed check attempts only no-replace restoration.
    pub fn detach(
        &self,
        store: &Store,
        locks: Option<&GitLocks>,
        verify: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let p = store.get(&self.project)?;
        store.change_catalog(|catalog| {
            if !self.stored(catalog) {
                return Err(invalid("Original managed instance is no longer registered"));
            }
            let plan = store.removal(catalog,&p,&self.working,Some(false))?;
            if !plan.removable || plan.workspace.branch.as_ref()!=Some(&self.branch)
                || plan.workspace.head.as_ref()!=Some(&self.head)
                || Checkout::read(&p.path,&self.working)?!=self.checkout {
                return Err(invalid("Removal status or Git identity changed"));
            }
            verify()?;
            let (original,saved,admins,retired) = self.locations(store,true)?;
            let name = self.working.file_name().and_then(|s|s.to_str())
                .ok_or_else(||invalid("Invalid managed checkout name"))?;
            let id = self.instance.to_string();
            if !locate(&self.checkout,&original,name,Part::Working)?
                || !locate(&self.checkout,&admins,&self.admin_name,Part::Admin)?
                || locate(&self.checkout,&saved,"checkout",Part::Working)?
                || locate(&self.checkout,&retired,&id,Part::Admin)? {
                return Err(invalid("Removal locations changed before detaching"));
            }
            write_record(&saved,self)?;
            sync_dir(&saved)?;
            let existing = Self::read(store,self.instance)?;
            if serde_json::to_value(existing)? != serde_json::to_value(self)? {
                return Err(invalid("Recovery record describes a different removal"));
            }
            let result = (|| {
                self.move_directory(&original,name,&saved,"checkout",Part::Working)?;
                verify()?;
                self.move_directory(&admins,&self.admin_name,&retired,&id,Part::Admin)?;
                verify()?;
                if let Some(locks) = locks { locks.release()?; }
                Ok(())
            })();
            if let Err(error) = result {
                self.restore(store).map_err(|_|io::Error::other(
                    "Inspect the saved removal record; automatic no-replace restoration could not finish"
                ))?;
                return Err(error);
            }
            Store::forget_removed(catalog,&p,&self.working);
            Ok(())
        })
    }

    fn move_directory(
        &self,
        from: &Dir,
        name: &str,
        to: &Dir,
        backup: &str,
        part: Part,
    ) -> io::Result<()> {
        if !locate(&self.checkout, from, name, part)? {
            return Err(invalid("Expected directory is missing"));
        }
        rename(from, name, to, backup)?;
        if !locate(&self.checkout, to, backup, part).unwrap_or(false) {
            // Someone replaced the source between lookup and rename. Return that entry
            // only if its original name is still unused. Otherwise leave it recoverable.
            rename(to, backup, from, name)?;
            return Err(invalid("Directory was replaced during removal"));
        }
        sync_dir(from)?;
        sync_dir(to)
    }
}
