//! Drops what Git keeps of a worktree whose folder is not there, once the owner has seen what
//! goes with it. Nothing at its path is touched, and its branch stays.
use super::*;
use crate::{
    canonical_path,
    git::missing::{self, Missing, Place},
    index::activity,
};
use std::fs;

/// What goes with the registration of a missing worktree, and where the worktree should be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    pub missing: Missing,
    pub place: Place,
    /// The commit it is on, or none on a branch without one.
    pub head: Option<String>,
    /// Commits that only its detached HEAD holds.
    pub only_here: u64,
    /// Commits that only its own log still has.
    pub only_logged: u64,
    /// Files with staged changes.
    pub staged: Vec<String>,
    pub unfinished: Option<&'static str>,
}

/// The files whose staged content is not in the commit it is on.
fn staged(admin: &Path, head: Option<&str>) -> io::Result<Vec<String>> {
    if !admin.join("index").try_exists()? {
        return Ok(vec![]);
    }
    let changed = ["diff-index", "--cached", "--name-only", "-z"];
    let mut git = branch::plain(admin);
    match head {
        Some(head) => git.args(changed).args([head, "--"]),
        None => git.args(["ls-files", "-z"]),
    };
    let names = git::checked(git.output()?)?;
    let names = names.split(|b| *b == 0).filter(|name| !name.is_empty());
    Ok(names
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

impl Store {
    /// What dropping the registration would lose, or why it is not possible.
    pub fn preview_drop(&self, p: &Project, shown: &Missing) -> io::Result<Registration> {
        let rows = missing::missing(p)?;
        let path = &shown.workspace.path;
        // Its folder can also be there and closed to us.
        if !rows.contains(shown) || path.join(".git").try_exists()? {
            return Err(invalid(
                "it is not missing any more, or something about it changed. Look at the list again",
            ));
        }
        if missing::returning(self, p)?.contains(path) {
            return Err(invalid(
                "it was archived, or its removal was interrupted, and it can still come back",
            ));
        }
        if let Some(reason) = &shown.locked {
            let reason = match reason.as_str() {
                "" => String::new(),
                reason => format!(" ({reason})"),
            };
            return Err(invalid(format!(
                "it is locked{reason}, which protects one on a disk that is away. If it is gone for good, run git worktree unlock \"{}\" in the project first",
                path.display()
            )));
        }
        let admin = &shown.admin;
        match fs::read_dir(admin.join("modules")).map(|mut rows| rows.next().is_some()) {
            Ok(true) => {
                return Err(invalid(
                    "Git keeps the data of its submodules there, which can hold commits that are nowhere else",
                ));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let mut unfinished = None;
        for (file, name) in force::UNFINISHED {
            if unfinished.is_none() && admin.join(file).try_exists()? {
                unfinished = Some(name);
            }
        }
        // Git reads its own files for a worktree without the folder. If it cannot, it would answer
        // for the project's main checkout.
        let own = branch::ask(admin, &["rev-parse", "--absolute-git-dir"])?.unwrap_or_default();
        if canonical_path(Path::new(&own))? != canonical_path(admin)? {
            return Err(invalid(format!(
                "Git cannot read its files for it in {}, so what would be lost is not known",
                admin.display()
            )));
        }
        let head = branch::ask(
            admin,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        )?;
        let only_here = match &shown.workspace.head {
            Some(head) => force::only_here(&p.path, head, None)?,
            None => 0,
        };
        Ok(Registration {
            missing: shown.clone(),
            place: shown.place()?,
            only_here,
            only_logged: branch::only_in_own_log(&p.path, admin, head.as_deref())?,
            staged: staged(admin, head.as_deref())?,
            unfinished,
            head,
        })
    }

    /// Drops the registration if all of it is still as `shown`, and never while its disk is away.
    /// Returns what went wrong after it was gone all the same.
    pub fn drop_registration(
        &self,
        p: &Project,
        shown: &Registration,
    ) -> io::Result<Option<String>> {
        let kept = |e: io::Error| io::Error::new(e.kind(), format!("Nothing was dropped: {e}."));
        if let Place::Disk(disk) = &shown.place {
            return Err(kept(invalid(format!(
                "its disk does not seem to be connected, there is none at {}",
                disk.display()
            ))));
        }
        let _mutation = activity::try_exclusive(self.profile_dir(), &p.path).map_err(kept)?;
        if self.preview_drop(p, &shown.missing).map_err(kept)? != *shown {
            return Err(kept(invalid(
                "something about it changed since it was shown. Look at it again",
            )));
        }
        let (path, admin) = (&shown.missing.workspace.path, &shown.missing.admin);
        let aside = admin
            .ancestors()
            .nth(2)
            .ok_or_else(|| invalid("Git keeps its files in an unknown place"))
            .map_err(kept)?
            .join(format!("ruca-dropped-{}", uuid::Uuid::new_v4()));
        #[cfg(test)]
        tests::BEFORE_DROP.with_borrow(|race| race.iter().for_each(|race| race()));
        // At once for every other Git, and still whole if the disk was connected just now.
        fs::rename(admin, &aside).map_err(kept)?;
        if !matches!(path.join(".git").try_exists(), Ok(false)) {
            fs::rename(&aside, admin).map_err(|e| {
                io::Error::other(format!(
                    "Its folder is there again, but Git's files for it are now in {}. Move that back to {}: {e}",
                    aside.display(),
                    admin.display()
                ))
            })?;
            return Err(kept(invalid("its folder is there again")));
        }
        let left = fs::remove_dir_all(&aside).err();
        let left = left.map(|e| format!("Git's old files are left in {}: {e}", aside.display()));
        let unrecorded = self.record_removed(p, path).err();
        let unrecorded = unrecorded.map(|e| format!("Ruca could not record it: {e}"));
        let problems: Vec<_> = left.into_iter().chain(unrecorded).collect();
        Ok((!problems.is_empty()).then(|| problems.join(" ")))
    }
}

#[cfg(test)]
mod tests;
