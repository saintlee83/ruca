//! A worktree whose folder was deleted by hand stays registered in Git, which then refuses to
//! make another at its path. As in Orca, only that one registration goes.
use super::*;
use crate::Store;

/// Drops what Git still has registered at `dest`, the empty folder just made for a new worktree.
/// A locked registration stays, and so does one with submodules, whose commits may be nowhere
/// else: Git then refuses the path and says why.
pub(super) fn drop_registration(store: &Store, project: &Project, dest: &Path) -> io::Result<()> {
    let common = checked(
        git(&project.path)
            .args(["rev-parse", "--git-common-dir"])
            .output()?,
    )?;
    let common = git_path(common.strip_suffix(b"\n").unwrap_or(&common));
    let admins = match fs::read_dir(project.path.join(common).join("worktrees")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        admins => admins?,
    };
    for admin in admins {
        let admin = admin?.path();
        if registered_at(&admin).as_deref() == Some(dest)
            && !admin.join("locked").try_exists()?
            && !admin.join("modules").try_exists()?
            && !returns(store, project, dest)?
        {
            fs::remove_dir_all(admin)?;
        }
    }
    Ok(())
}

/// The folder a worktree's Git administration directory belongs to.
fn registered_at(admin: &Path) -> Option<PathBuf> {
    let link = fs::read(admin.join("gitdir")).ok()?;
    // Git can write it relative to the administration directory.
    let link = admin.join(git_path(link.trim_ascii_end()));
    let folder = link.parent()?;
    let parent = canonical_path(folder.parent()?).ok()?;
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
