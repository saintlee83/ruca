//! Pinned filesystem and Git helpers for owner-selected physical checkout archives.
use super::*;
pub(super) fn command(dir: &Path) -> Command {
    let mut g = git::git(dir);
    g.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_CONFIG_COUNT")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.ignoreStat=false",
            "-c",
            "core.fileMode=true",
            "-c",
            "submodule.recurse=false",
        ]);
    g
}
pub(super) fn checked(cmd: &mut Command) -> io::Result<Vec<u8>> {
    git::checked(cmd.output()?)
}
pub(super) fn line(cmd: &mut Command) -> io::Result<String> {
    Ok(git::git_line(&checked(cmd)?)?.into())
}
pub(super) fn nullable<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
pub(super) fn present(path: &Path) -> io::Result<bool> {
    Ok(nullable(fs::symlink_metadata(path))?.is_some())
}
pub(super) fn id(dir: &Dir) -> io::Result<FileId> {
    FileId::from(dir.dir_metadata()?)
}
pub(super) fn safe_git(repo: &Path) -> io::Result<()> {
    // A physical restore supports ordinary local objects. Never start a configured content
    // filter, fetch missing objects, recurse submodules or silently change sparse materialization.
    let out=command(repo).args(["config","--name-only","--get-regexp",r"^(filter\.|extensions\.partialclone$|remote\..*\.(promisor|partialclonefilter)$|core\.sparsecheckout$|extensions\.worktreerelativepaths$|worktree\.userelativepaths$)"]).output()?;
    if out.status.code() != Some(1) {
        return Err(invalid(
            "This archive requires an ordinary local repository without filters, relative worktree links, sparse checkout or partial clone",
        ));
    }
    Ok(())
}
pub(super) fn clean(path: &Path) -> io::Result<()> {
    safe_git(path)?;
    let index = checked(command(path).args(["ls-files", "--stage", "-v", "-z"]))?;
    if index.split(|b| *b == 0).filter(|r| !r.is_empty()).any(|r| {
        !(r.starts_with(b"H 100644 ") || r.starts_with(b"H 100755 "))
            || !r
                .splitn(2, |b| *b == b'\t')
                .next()
                .is_some_and(|m| m.ends_with(b" 0"))
    }) {
        return Err(invalid(
            "The Git index contains skipped, unmerged, linked or nonregular entries",
        ));
    }
    let changes = checked(command(path).args([
        "status",
        "--porcelain=v1",
        "--ignored",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "-z",
    ]))?;
    if !changes.is_empty() {
        return Err(invalid(
            "Checkout has modified, staged, untracked or ignored files",
        ));
    }
    Ok(())
}
pub(super) fn check_project(store: &Store, p: &Project, path: &Path) -> io::Result<()> {
    if p.kind != ProjectKind::Git
        || path.parent() != Some(store.retirement_root(p)?.as_path())
        || path == p.path
    {
        return Err(invalid(
            "Select a direct managed linked checkout of this Git project",
        ));
    }
    Ok(())
}
pub(super) fn workspace(p: &Project, path: &Path) -> io::Result<Workspace> {
    workspaces(p)?
        .into_iter()
        .find(|w| w.path == path && !w.is_main)
        .ok_or_else(|| invalid("Managed Git checkout not registered"))
}
pub(super) fn snapshot(c: &Catalog, p: &Project, path: &Path) -> io::Result<Record> {
    let r = c
        .checkout_archives
        .get(&p.path)
        .and_then(|rows| rows.get(path))
        .ok_or_else(|| invalid("No physical archive for this project and checkout"))?;
    if r.primary != Checkout::read(&p.path, &p.path)? {
        return Err(invalid("The original Git repository was replaced"));
    }
    Ok(r.clone())
}
pub(super) fn save(c: &mut Catalog, p: &Project, path: &Path, r: Record) {
    c.checkout_archives
        .entry(p.path.clone())
        .or_default()
        .insert(path.to_owned(), r);
}
pub(super) fn normalize(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let leaf = path
        .file_name()
        .ok_or_else(|| invalid("Expected an exact worktree path"))?;
    Ok(canonical_path(
        path.parent()
            .ok_or_else(|| invalid("Missing worktree parent"))?,
    )?
    .join(leaf))
}
pub(super) fn stage_directory(profile: &Path, operation: Uuid, create: bool) -> io::Result<Dir> {
    let mut dir = root(&canonical_path(profile)?)?;
    for part in ["worktree-archive-staging".to_owned(), operation.to_string()] {
        if create {
            let mut mode = DirBuilder::new();
            mode.mode(0o700);
            match dir.create_dir_with(&part, &mode) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        dir = dir.open_dir_nofollow(part)?;
        use cap_std::fs::MetadataExt;
        if dir.dir_metadata()?.mode() & 0o077 != 0
            || dir.dir_metadata()?.uid() != unsafe { libc::geteuid() }
        {
            return Err(invalid(
                "Archive staging must be private and owner-controlled",
            ));
        }
    }
    Ok(dir)
}
pub(super) fn branch_tip(p: &Project, r: &Record) -> io::Result<String> {
    let reference = format!("refs/heads/{}", r.branch);
    line(command(&p.path).args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{reference}^{{commit}}"),
    ]))
}
pub(super) fn admin_name(p: &Project, path: &Path) -> io::Result<String> {
    let admin = PathBuf::from(line(
        command(path).args(["rev-parse", "--absolute-git-dir"]),
    )?);
    if admin.parent() != Some(p.path.join(".git/worktrees").as_path()) {
        return Err(invalid("Unexpected linked Git administration directory"));
    }
    admin
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_owned)
        .ok_or_else(|| invalid("Expected a local worktree administration name"))
}
pub(super) fn archive_time() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis()
        .try_into()
        .map_err(io::Error::other)
}
pub(super) fn sync_dir(d: &Dir) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags, fsync, openat};
    fsync(openat(
        d,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)?;
    Ok(())
}
pub(super) fn repair_link(admin: &Dir, src: &Path, dst: &Path, locked: bool) -> io::Result<()> {
    let value = crate::repo_hooks::read_single_config(admin, "gitdir", 8192)?
        .ok_or_else(|| invalid("Missing Git worktree backlink"))?;
    let new = dst.join(".git");
    if Path::new(value.trim_end_matches('\n')) == new {
        return Ok(());
    }
    if !locked || Path::new(value.trim_end_matches('\n')) != src.join(".git") {
        return Err(invalid("Git worktree backlink belongs to another checkout"));
    }
    let name = format!(".ruca-gitdir-{}", Uuid::new_v4());
    let mut opt = OpenOptions::new();
    opt.write(true)
        .create_new(true)
        .mode(0o600)
        .follow(FollowSymlinks::No);
    let mut f = admin.open_with(&name, &opt)?;
    let ours = FileId::from(f.metadata()?)?;
    let prior = FileId::from(admin.symlink_metadata("gitdir")?)?;
    writeln!(f, "{}", new.display())?;
    f.sync_all()?;
    let exchange = || {
        rustix::fs::renameat_with(
            admin,
            &name,
            admin,
            "gitdir",
            rustix::fs::RenameFlags::EXCHANGE,
        )
        .map_err(io::Error::from)
    };
    let is = |n: &str, id: &FileId| -> io::Result<bool> {
        Ok(FileId::from(admin.symlink_metadata(n)?)? == *id)
    };
    exchange()?;
    if is(&name, &prior)?
        && crate::repo_hooks::read_single_config(admin, &name, 8192)?.as_ref() == Some(&value)
    {
        // Only the captured backlink was displaced. A crash here leaves a harmless private copy.
        admin.remove_file(&name)?;
        return sync_dir(admin);
    }
    if is("gitdir", &ours)? {
        exchange()?;
        if is(&name, &ours)? {
            admin.remove_file(&name)?;
            sync_dir(admin)?;
        }
    }
    Err(io::Error::other(format!(
        "Git backlink changed during publication; preserve and inspect the Git administration including {name}"
    )))
}
