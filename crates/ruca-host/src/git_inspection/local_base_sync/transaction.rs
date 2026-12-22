//! One Git transaction over the three selected refs. Only pinned files-backend
//! ref directories are visible in this private bare repository. Its object
//! store holds two verified commits. Git reads no checkout config or index.
use super::{
    BAD, BUSY, CHANGED, DENIED, Fault, INELIGIBLE, Plan, Store, checkout::Dirs, receipt::Receipt,
};
use crate::{
    files,
    git_inspection::{branch_create::dir_id, oid},
};
use git2::{ObjectType, Repository};
use ruca_workspace::{diagnostics, hook_inspection::source::refs};
use same_file::Handle;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub(super) struct Git {
    program: PathBuf,
    identity: Handle,
    version: files::Snapshot,
}

fn version(file: &Handle) -> Result<files::Snapshot, Fault> {
    files::snapshot_limit(file.as_file(), io::sink(), false, 128 * 1024 * 1024).map_err(|_| DENIED)
}

impl Git {
    pub(super) fn open(store: &Store, worktree: &Path) -> Result<Self, Fault> {
        let search = diagnostics::search_path().map_err(|_| BAD)?;
        let program = diagnostics::locate("git", &search)
            .ok_or(INELIGIBLE)?
            .canonicalize()
            .map_err(|_| BAD)?;
        if program.starts_with(worktree)
            || program.starts_with(store.profile_dir().canonicalize().map_err(|_| BAD)?)
            || store
                .list()
                .map_err(|_| BAD)?
                .iter()
                .any(|p| program.starts_with(&p.path))
        {
            return Err(DENIED);
        }
        let identity = Handle::from_path(&program).map_err(|_| BAD)?;
        let version = version(&identity)?;
        Ok(Self {
            program,
            identity,
            version,
        })
    }
    fn command(&self, root: &Path) -> Result<Command, Fault> {
        if Handle::from_path(&self.program).map_err(|_| DENIED)? != self.identity
            || !self.version.same_bytes(&version(&self.identity)?)
        {
            return Err(DENIED);
        }
        let mut cmd = Command::new(&self.program);
        cmd.env_clear()
            .current_dir(root)
            .env("PATH", self.program.parent().ok_or(DENIED)?)
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("empty"))
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_DIR", root)
            .env("GIT_COMMITTER_NAME", "ruca")
            .env("GIT_COMMITTER_EMAIL", "ruca@localhost")
            .args([
                "--no-pager",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "gc.auto=0",
                "update-ref",
                "--no-deref",
                "--create-reflog",
                "--stdin",
                "-m",
            ])
            .stdin(Stdio::piped())
            .stderr(Stdio::null());
        Ok(cmd)
    }
}

fn view(
    store: &Store,
    repo: &Repository,
    plan: &Plan,
    dirs: &Dirs,
) -> Result<tempfile::TempDir, Fault> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("base-ref-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let scratch = builder.tempdir_in(store.profile_dir()).map_err(|_| BAD)?;
    let root = scratch.path();
    let mut init = git2::RepositoryInitOptions::new();
    init.bare(true)
        .external_template(false)
        .object_format(repo.object_format());
    let isolated = Repository::init_opts(root, &init).map_err(|_| INELIGIBLE)?;
    let to = isolated.odb().map_err(|_| BAD)?;
    let from = repo.odb().map_err(|_| BAD)?;
    for tip in [&plan.request.local_oid, &plan.request.remote_oid] {
        let id = oid(repo, tip)?;
        let (size, kind) = from.read_header(id).map_err(|_| INELIGIBLE)?;
        if kind != ObjectType::Commit || size > 4 * 1024 * 1024 {
            return Err(INELIGIBLE);
        }
        let obj = from.read(id).map_err(|_| INELIGIBLE)?;
        if to.write(ObjectType::Commit, obj.data()).map_err(|_| BAD)? != id {
            return Err(INELIGIBLE);
        }
    }
    drop(to);
    drop(isolated);
    fs::write(root.join("HEAD"), format!("{}\n", plan.request.remote_oid)).map_err(|_| BAD)?;
    if !dirs.packed.is_empty() {
        fs::write(root.join("packed-refs"), &dirs.packed).map_err(|_| BAD)?;
    }
    fs::remove_dir(root.join("refs/heads")).map_err(|_| BAD)?;
    let common = repo.commondir().canonicalize().map_err(|_| DENIED)?;
    for (path, dir) in [
        ("refs/heads", &dirs.heads),
        ("refs/remotes/origin", dirs.origin()?),
        ("logs/refs/heads", &dirs.logs),
    ] {
        let actual = common.join(path);
        if Handle::from_path(&actual).map_err(|_| DENIED)? != dir_id(dir)? {
            return Err(DENIED);
        }
        let dst = root.join(path);
        fs::create_dir_all(dst.parent().ok_or(BAD)?).map_err(|_| BAD)?;
        link(&actual, &dst)?;
    }
    Ok(scratch)
}

#[cfg(unix)]
fn link(actual: &Path, dst: &Path) -> Result<(), Fault> {
    std::os::unix::fs::symlink(actual, dst).map_err(|_| INELIGIBLE)
}
#[cfg(not(unix))]
fn link(_: &Path, _: &Path) -> Result<(), Fault> {
    Err(INELIGIBLE)
}

pub(super) fn label(receipt: &Receipt, undo: bool) -> String {
    let action = if undo { "restore" } else { "sync" };
    format!("ruca: {action} local base {}", receipt.witness)
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            match self.0.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn locks(dirs: &Dirs, plan: &Plan, receipt: &Receipt, undo: bool) -> Result<(), Fault> {
    let r = &plan.request;
    for (dir, name, value) in [
        (
            &dirs.heads,
            &r.branch,
            if undo {
                r.local_oid.as_str()
            } else {
                &r.remote_oid
            },
        ),
        (
            &dirs.heads,
            &receipt.backup,
            if undo { "" } else { &r.local_oid },
        ),
        (dirs.origin()?, &r.branch, ""),
    ] {
        let leaf = format!("{name}.lock");
        let contents = refs::ref_file(dir, &leaf, 128)
            .map_err(|_| CHANGED)?
            .ok_or(CHANGED)?;
        if contents.trim_end() != value {
            return Err(CHANGED);
        }
    }
    Ok(())
}

pub(super) fn write(
    store: &Store,
    repo: &Repository,
    plan: &Plan,
    dirs: &Dirs,
    receipt: &Receipt,
    undo: bool,
    mut permit: impl FnMut() -> Result<(), Fault>,
) -> Result<(), Fault> {
    let scratch = view(store, repo, plan, dirs)?;
    let output = scratch.path().join("reply");
    let stdout = fs::File::create_new(&output).map_err(|_| BAD)?;
    let mut cmd = plan.git.command(scratch.path())?;
    cmd.stdout(Stdio::from(stdout)).arg(label(receipt, undo));
    let mut child = Running(cmd.spawn().map_err(|_| BAD)?);
    let r = &plan.request;
    let (from, to, op) = if undo {
        (&r.remote_oid, &r.local_oid, "verify")
    } else {
        (&r.local_oid, &r.remote_oid, "create")
    };
    let script = format!(
        "start\nverify {} {}\n{op} refs/heads/{} {}\nupdate refs/heads/{} {to} {from}\nprepare\n",
        plan.tracking, r.remote_oid, receipt.backup, r.local_oid, r.branch
    );
    let mut input = child.0.stdin.take().ok_or(BAD)?;
    input.write_all(script.as_bytes()).map_err(|_| BAD)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while fs::read(&output).map_err(|_| BAD)? != b"start: ok\nprepare: ok\n" {
        if child.0.try_wait().map_err(|_| BAD)?.is_some() || Instant::now() >= deadline {
            return Err(BUSY);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Git has all CAS locks. Dropping the pipe before "commit" aborts the transaction.
    locks(dirs, plan, receipt, undo)?;
    permit()?;
    locks(dirs, plan, receipt, undo)?;
    input.write_all(b"commit\n").map_err(|_| BAD)?;
    drop(input);
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(status) = child.0.try_wait().map_err(|_| BAD)? {
            return if status.success() { Ok(()) } else { Err(BAD) };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(BAD)
}
