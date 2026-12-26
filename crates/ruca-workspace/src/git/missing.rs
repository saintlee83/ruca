//! A worktree whose folder is not there stays registered in Git, which then refuses to make another
//! at its path. Its folder can have been deleted by hand, or lie on a disk that is away while the
//! mount point is an empty folder, which nothing tells apart. The registration holds what is staged
//! there, and commits that no branch has. So it is never dropped here, unlike in Orca.
use super::*;
use crate::Store;

pub(crate) struct Missing {
    pub path: PathBuf,
    branch: Option<String>,
    locked: bool,
}

/// The worktrees of the project that Git has registered and whose folder is not there.
pub(crate) fn missing(project: &Project) -> io::Result<Vec<Missing>> {
    let common = checked(
        git(&project.path)
            .args(["rev-parse", "--git-common-dir"])
            .output()?,
    )?;
    let common = git_path(common.strip_suffix(b"\n").unwrap_or(&common));
    let admins = match fs::read_dir(project.path.join(common).join("worktrees")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        admins => admins?,
    };
    let mut found = Vec::new();
    for admin in admins {
        let admin = admin?.path();
        if let Some(path) = registered_at(&admin)
            && !path.join(".git").exists()
        {
            let head = fs::read_to_string(admin.join("HEAD")).unwrap_or_default();
            let branch = head.trim_end().strip_prefix("ref: refs/heads/");
            let branch = branch.map(str::to_owned);
            let locked = admin.join("locked").exists();
            found.push(Missing {
                path,
                branch,
                locked,
            });
        }
    }
    Ok(found)
}

impl Missing {
    pub(super) fn has(&self, branch: &str) -> bool {
        self.branch.as_deref() == Some(branch)
    }

    /// Why nothing is made in its place, and what the user can do.
    pub(super) fn refusal(&self, store: &Store, project: &Project) -> io::Result<io::Error> {
        let path = self.path.display();
        let why = if returns(store, project, &self.path)? {
            format!(
                "The workspace {path} was archived, or its removal was interrupted, and it can still come back there."
            )
        } else {
            // Git removes neither a locked one nor one with something else in its place.
            let (there, first) = if self.path.symlink_metadata().is_ok() {
                (
                    "what is there now is not that worktree",
                    "move away what is there now, then ",
                )
            } else {
                ("the folder is not there", "")
            };
            let unlock = if self.locked {
                format!("git worktree unlock \"{path}\" and then ")
            } else {
                String::new()
            };
            format!(
                "Git still has a worktree at {path}, but {there}. If it is on a disk that is away, connect the disk. If it is gone for good, {first}run {unlock}git worktree remove \"{path}\" in the project. That also drops what was staged there and commits that are on no branch."
            )
        };
        Ok(io::Error::new(
            ErrorKind::AlreadyExists,
            format!("{why} No worktree was made. You can choose another name or folder instead."),
        ))
    }
}

/// The folder a worktree's Git administration directory belongs to.
fn registered_at(admin: &Path) -> Option<PathBuf> {
    let link = fs::read(admin.join("gitdir")).ok()?;
    // Git can write it relative to the administration directory.
    let link = admin.join(git_path(link.trim_ascii_end()));
    let folder = link.parent()?;
    let parent = folder.parent()?;
    let parent = canonical_path(parent).unwrap_or_else(|_| parent.to_owned());
    Some(parent.join(folder.file_name()?))
}

/// Whether an archive or a removal of Ruca's own that was interrupted holds the checkout, and
/// needs its registration to put it back.
fn returns(store: &Store, project: &Project, dest: &Path) -> io::Result<bool> {
    let archives = store.catalog()?.checkout_archives;
    if archives
        .get(&project.path)
        .is_some_and(|rows| rows.contains_key(dest))
    {
        return Ok(true);
    }
    let records = match fs::read_dir(store.profile_dir().join("worktree-removals")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        records => records?,
    };
    for record in records {
        let record = match fs::read(record?.path().join("record.json")) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            record => record?,
        };
        let record: serde_json::Value = serde_json::from_slice(&record)?;
        if record["working"].as_str() == dest.to_str() {
            return Ok(true);
        }
    }
    Ok(false)
}
