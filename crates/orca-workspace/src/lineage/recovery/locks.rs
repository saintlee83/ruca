//! Git recognizes the conventional lock names. Private hard links keep each lock's exact
//! inode alive across process death and prevent an unrelated later lock from inheriting it.
use super::*;
use cap_std::fs::File;
use cap_std::fs::MetadataExt;
use std::os::unix::fs::MetadataExt as _;

const LABELS: [&str; 3] = ["branch", "HEAD", "index"];

struct Entry {
    parent: Dir,
    name: String,
    witness: File,
}

struct Files {
    saved: Dir,
    entries: Vec<Entry>,
}

#[derive(PartialEq)]
enum State {
    Absent,
    Owned,
    Other,
}

fn state(dir: &Dir, name: &str, witness: &File) -> io::Result<State> {
    let m = match dir.symlink_metadata(name) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::Absent),
        Err(e) => return Err(e),
    };
    let w = witness.metadata()?;
    Ok(if m.is_file() && m.dev() == w.dev() && m.ino() == w.ino() {
        State::Owned
    } else {
        State::Other
    })
}

fn file(dir: &Dir, name: &str, create: bool) -> io::Result<File> {
    let mut opt = OpenOptions::new();
    opt.read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .follow(FollowSymlinks::No);
    use cap_fs_ext::OpenOptionsSyncExt;
    opt.nonblock(true);
    let f = dir.open_with(name, &opt)?;
    let m = f.metadata()?;
    if !m.is_file() || m.mode() & 0o077 != 0 || m.uid() != dir.dir_metadata()?.uid() || m.len() != 0
    {
        return Err(invalid("Invalid removal lock witness"));
    }
    Ok(f)
}

impl Files {
    fn open(r: &Recovery, store: &Store, create: bool) -> io::Result<Self> {
        let (_, _, admins, retired) = r.locations(store, create)?;
        let saved = private_child(&retired, &format!(".locks-{}", r.instance), create)?;
        let admin = if locate(&r.checkout, &admins, &r.admin_name, Part::Admin).unwrap_or(false) {
            admins.open_dir_nofollow(&r.admin_name)?
        } else {
            retired.open_dir_nofollow(r.instance.to_string())?
        };
        if !r.checkout.matches_dir(&admin, Part::Admin)? {
            return Err(invalid("Original Git administration is unavailable"));
        }
        let mut refs = r
            .common()?
            .open_dir_nofollow("refs")?
            .open_dir_nofollow("heads")?;
        // The branch was read from Git. Revalidate each stored component before reopening its
        // private filesystem path, including when optional libgit2 inspection is disabled.
        if r.branch.split('/').any(|s| {
            s.is_empty()
                || s.starts_with('.')
                || s.ends_with(".lock")
                || s.contains('\\')
                || s.chars().any(char::is_control)
        }) {
            return Err(invalid("Invalid branch in removal record"));
        }
        let mut parts = r.branch.split('/').peekable();
        let leaf = loop {
            let p = parts.next().ok_or_else(|| invalid("Missing branch name"))?;
            if parts.peek().is_none() {
                break p;
            }
            refs = refs.open_dir_nofollow(p)?;
        };
        let mut entries = Vec::new();
        for ((parent, name), label) in [
            (refs, format!("{leaf}.lock")),
            (admin.try_clone()?, "HEAD.lock".into()),
            (admin, "index.lock".into()),
        ]
        .into_iter()
        .zip(LABELS)
        {
            entries.push(Entry {
                parent,
                name,
                witness: file(&saved, label, create)?,
            });
        }
        if create {
            sync_dir(&saved)?;
        }
        Ok(Self { saved, entries })
    }

    fn clear(&self, i: usize) -> io::Result<()> {
        let e = &self.entries[i];
        // A crash can occur after the move but before the private name was cleared.
        let retained = format!("released-{}", LABELS[i]);
        match state(&self.saved, &retained, &e.witness)? {
            State::Absent => (),
            State::Owned => {
                self.saved.remove_file(&retained)?;
                sync_dir(&self.saved)?;
            }
            State::Other => {
                return Err(io::Error::other(format!(
                    "Inspect a concurrent writer's preserved lock at {retained} in the removal lock directory"
                )));
            }
        }
        if state(&e.parent, &e.name, &e.witness)? != State::Owned {
            return Ok(());
        }
        match rename(&e.parent, &e.name, &self.saved, &retained) {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        }
        if state(&self.saved, &retained, &e.witness)? != State::Owned {
            // If the owner independently replaced the name between lookup and rename, restore
            // it exclusively. A further winner keeps its own name and the displaced bytes survive.
            rename(&self.saved,&retained,&e.parent,&e.name).map_err(|_| io::Error::other(format!(
                "A concurrent Git lock is retained in the owner's removal lock directory as {retained}"
            )))?;
            return Err(invalid("A Git lock changed during recovery"));
        }
        sync_dir(&e.parent)?;
        self.saved.remove_file(&retained)?;
        sync_dir(&self.saved)
    }
}

pub struct GitLocks {
    files: Files,
    // Release only the names created by this attempt. Acquiring one lock may fail after others succeeded.
    acquired: usize,
    _lease: std::fs::File,
}
impl GitLocks {
    pub fn owns_names(&self) -> io::Result<bool> {
        for e in &self.files.entries {
            if state(&e.parent, &e.name, &e.witness)? != State::Owned {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn release(&self) -> io::Result<()> {
        for i in (0..self.acquired).rev() {
            self.files.clear(i)?;
        }
        Ok(())
    }
}
impl Drop for GitLocks {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

impl Recovery {
    pub(super) fn lease(&self, store: &Store) -> io::Result<std::fs::File> {
        let dir = self.folder(store, true)?;
        let lease = file(&dir, "operation.lock", true)?.into_std();
        if lease.metadata()?.nlink() != 1 {
            return Err(invalid("Invalid removal activity lock"));
        }
        lease.try_lock().map_err(io::Error::from)?;
        Ok(lease)
    }

    pub(super) fn common(&self) -> io::Result<Dir> {
        let d = crate::index::scoped::root(&self.project)?.open_dir_nofollow(".git")?;
        if !self.checkout.matches_dir(&d, Part::Common)? {
            return Err(invalid("Git administration identity changed"));
        }
        Ok(d)
    }

    /// Persist the owner recovery record and witnesses before publishing even the first Git lock.
    pub fn acquire_git_locks(
        &self,
        store: &Store,
        approved_refs: &Dir,
        approved_admin: &Dir,
    ) -> io::Result<GitLocks> {
        let lease = self.lease(store)?;
        let files = Files::open(self, store, true)?;
        for (expected, current) in [
            (approved_refs, &files.entries[0].parent),
            (approved_admin, &files.entries[1].parent),
        ] {
            let a = expected.dir_metadata()?;
            let b = current.dir_metadata()?;
            if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
                return Err(invalid("Approved Git directory identity changed"));
            }
        }
        let slot = self.folder(store, false)?;
        write_record(&slot, self)?;
        sync_dir(&slot)?;
        let old = Self::read(store, self.instance)?;
        if old != *self {
            // An ordinary failed attempt can be reapproved at another commit or branch. Only
            // rotate its record if both original directories and the same registration still
            // exist, and none of its published Git locks or retained directories survive.
            let (working, _, admins, retired) = old.locations(store, false)?;
            let name = old
                .working
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| invalid("Invalid checkout name"))?;
            if old.project != self.project
                || old.working != self.working
                || old.checkout != self.checkout
                || old.admin_name != self.admin_name
                || old.registration != self.registration
                || !old.stored(&store.catalog()?)
                || !locate(&old.checkout, &working, name, Part::Working)?
                || !locate(&old.checkout, &admins, &old.admin_name, Part::Admin)?
                || locate(&old.checkout, &slot, "checkout", Part::Working)?
                || locate(
                    &old.checkout,
                    &retired,
                    &old.instance.to_string(),
                    Part::Admin,
                )?
            {
                return Err(invalid("Recover the earlier managed removal first"));
            }
            for e in &files.entries {
                // The original hard link pins the inode even if Git removed its old branch directory.
                if e.witness.metadata()?.nlink() != 1 {
                    return Err(invalid("Recover the earlier Git locks first"));
                }
            }
            // Keep the old record readable until the new manifest has reached disk.
            write_record_at(&slot, self, true)?;
            sync_dir(&slot)?;
        }
        let mut locks = GitLocks {
            files,
            acquired: 0,
            _lease: lease,
        };
        for (i, label) in LABELS.into_iter().enumerate() {
            let e = &locks.files.entries[i];
            if e.witness.metadata()?.nlink() != 1 {
                return Err(invalid(
                    "Recover interrupted Git locks before retrying removal",
                ));
            }
            locks.files.saved.hard_link(label, &e.parent, &e.name)?;
            locks.acquired += 1;
            if state(&e.parent, &e.name, &e.witness)? != State::Owned {
                return Err(invalid("Git lock publication changed"));
            }
            sync_dir(&e.parent)?;
        }
        Ok(locks)
    }

    fn recorded_git_locks(&self, store: &Store) -> io::Result<Option<Files>> {
        let (_, _, _, retired) = self.locations(store, false)?;
        let witnesses = format!(".locks-{}", self.instance);
        match retired.symlink_metadata(&witnesses) {
            Ok(_) => Files::open(self, store, false).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn git_lock_status(&self, store: &Store) -> serde_json::Value {
        let inspect = || -> io::Result<serde_json::Value> {
            let Some(files) = self.recorded_git_locks(store)? else {
                return Ok("unrecorded".into());
            };
            let mut status = serde_json::Map::new();
            for (e, label) in files.entries.iter().zip(LABELS) {
                let owner = match state(&e.parent, &e.name, &e.witness)? {
                    State::Absent => "clear",
                    State::Owned => "heldByRemoval",
                    State::Other => "otherWriter",
                };
                status.insert(label.into(), owner.into());
            }
            Ok(status.into())
        };
        inspect().unwrap_or_else(|_| "unavailable".into())
    }

    pub(super) fn recover_git_locks(&self, store: &Store) -> io::Result<()> {
        // Older records do not authorize deleting an unwitnessed lock.
        if let Some(files) = self.recorded_git_locks(store)? {
            for i in (0..files.entries.len()).rev() {
                files.clear(i)?;
            }
        }
        Ok(())
    }
}
