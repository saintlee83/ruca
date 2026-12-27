//! A worktree whose folder is not there stays registered in Git, which then refuses to make another
//! at its path. Its folder can have been deleted by hand, or lie on a disk that is away while the
//! mount point is an empty folder, which nothing tells apart. The registration holds what is staged
//! there, and commits that no branch has. So making a worktree never drops it, unlike in Orca:
//! only the user does, in [`crate::lineage::registration`].
use super::*;
use crate::Store;
use std::collections::HashSet;

/// A worktree that Git has registered and whose folder is not there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    /// Its head is known only if it is on no branch.
    pub workspace: Workspace,
    /// Why it is locked, which can be empty.
    pub locked: Option<String>,
    /// Git's own files for it.
    pub admin: PathBuf,
}

/// What is known of the place where the folder should be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// The disk that is connected here is away.
    Disk(PathBuf),
    /// An empty folder is there, as where a disk can be connected.
    Empty,
    /// Something else is there.
    Taken,
    /// Nothing is there, and this is the first folder on the way that is not.
    Gone(PathBuf),
}

/// Where systems connect disks, and how many folders below that a disk is.
const DISKS: [(&str, usize); 4] = [
    ("/Volumes", 1),
    ("/run/media", 2),
    ("/media", 2),
    ("/mnt", 1),
];

/// The worktrees of the project that Git has registered and whose folder is not there.
pub(crate) fn missing(project: &Project) -> io::Result<Vec<Missing>> {
    let common = checked(reach::output(
        &project.path,
        git(&project.path).args(["rev-parse", "--git-common-dir"]),
    )?)?;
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
            let commit = Some(head.trim_end()).filter(|head| {
                matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit())
            });
            let locked = match fs::read(admin.join("locked")) {
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                // One that cannot be read still says that it is locked.
                reason => Some(reason.unwrap_or_default()),
            };
            found.push(Missing {
                workspace: Workspace {
                    path,
                    branch: branch.map(str::to_owned),
                    head: commit.map(str::to_owned),
                    is_main: false,
                },
                locked: locked.map(|reason| String::from_utf8_lossy(&reason).trim().to_owned()),
                admin,
            });
        }
    }
    found.sort_by(|a, b| a.workspace.path.cmp(&b.workspace.path));
    Ok(found)
}

impl Missing {
    pub(super) fn has(&self, branch: &str) -> bool {
        self.workspace.branch.as_deref() == Some(branch)
    }

    /// Whether its folder was deleted or is on a disk that is away, as far as that shows.
    pub(crate) fn place(&self) -> io::Result<Place> {
        let path = &self.workspace.path;
        let empty =
            |dir: &Path| Ok::<_, io::Error>(dir.is_dir() && dir.read_dir()?.next().is_none());
        for (under, depth) in DISKS {
            if let Ok(rest) = path.strip_prefix(under)
                && rest.components().count() > depth
            {
                let disk: PathBuf = rest.components().take(depth).collect();
                let disk = Path::new(under).join(disk);
                // The folder can stay where the disk was.
                if !disk.try_exists()? || empty(&disk)? {
                    return Ok(Place::Disk(disk));
                }
            }
        }
        if path.symlink_metadata().is_ok() {
            return Ok(if empty(path)? {
                Place::Empty
            } else {
                Place::Taken
            });
        }
        let gone = path.ancestors().take_while(|dir| !dir.exists());
        let gone = gone.last().unwrap_or(path);
        // A drive of Windows.
        Ok(match gone.parent() {
            Some(_) => Place::Gone(gone.to_owned()),
            None => Place::Disk(gone.to_owned()),
        })
    }

    /// Why nothing is made in its place, and what the user can do.
    pub(super) fn refusal(&self, store: &Store, project: &Project) -> io::Result<io::Error> {
        let path = self.workspace.path.display();
        let why = if returning(store, project)?.contains(&self.workspace.path) {
            format!(
                "The workspace {path} was archived, or its removal was interrupted, and it can still come back there."
            )
        } else {
            // Git removes neither a locked one nor one with something else in its place.
            let (there, first) = if self.workspace.path.symlink_metadata().is_ok() {
                (
                    "what is there now is not that worktree",
                    "move away what is there now, then ",
                )
            } else {
                ("the folder is not there", "")
            };
            let unlock = if self.locked.is_some() {
                format!("git worktree unlock \"{path}\" and then ")
            } else {
                String::new()
            };
            format!(
                "Git still has a worktree at {path}, but {there}. If it is on a disk that is away, connect the disk. If it is gone for good, {first}run {unlock}git worktree remove \"{path}\" in the project. That also drops what was staged there and commits that are on no branch. Its row in Ruca's sidebar, marked Missing, shows what these are."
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

/// The checkouts that an archive or a removal of Ruca's own that was interrupted holds, and
/// needs their registration to put them back.
pub(crate) fn returning(store: &Store, project: &Project) -> io::Result<HashSet<PathBuf>> {
    let mut archives = store.catalog()?.checkout_archives;
    let mut held: HashSet<_> = archives
        .remove(&project.path)
        .into_iter()
        .flat_map(|rows| rows.into_keys())
        .collect();
    let records = match fs::read_dir(store.profile_dir().join("worktree-removals")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(held),
        records => records?,
    };
    for record in records {
        let record = match fs::read(record?.path().join("record.json")) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            record => record?,
        };
        let record: serde_json::Value = serde_json::from_slice(&record)?;
        held.extend(record["working"].as_str().map(PathBuf::from));
    }
    Ok(held)
}
