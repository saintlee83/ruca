use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, ErrorKind, Read, Seek},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::{PoisonError, RwLock, mpsc},
    time::Duration,
};

use crate::{
    Project, ProjectKind, Workspace, canonical_path, diagnostics::locate, directory,
    index::remote::GRACE, invalid, reach,
};
pub(crate) mod adding;
use adding::Files;
mod fork;
pub(crate) mod missing;

#[derive(Clone, Copy)]
pub(super) enum Start<'a> {
    Existing,
    New(&'a str),
    Fork(&'a Workspace, &'a crate::lineage::Checkout),
}

/// The PATH of the login shell, once it is known. An app started from the Finder or a launcher has
/// a shorter one, without the helpers that the user's Git configuration names.
static SEARCH_PATH: RwLock<Option<OsString>> = RwLock::new(None);

pub fn set_git_search_path(path: OsString) {
    *SEARCH_PATH.write().unwrap_or_else(PoisonError::into_inner) = Some(path);
}

/// The SSH agent of the login shell, where Git is to use that one.
static SSH_AGENT: RwLock<Option<OsString>> = RwLock::new(None);

/// Sets `SSH_AUTH_SOCK` for every Git of this process, or leaves that as the process has it.
pub fn set_git_ssh_agent(socket: Option<OsString>) {
    *SSH_AGENT.write().unwrap_or_else(PoisonError::into_inner) = socket;
}

/// The PATH for a Git that works in `path`. None before one was set, and for a repository that
/// holds all its folders.
pub(crate) fn search_path(path: &Path) -> Option<OsString> {
    let set = SEARCH_PATH.read().unwrap_or_else(PoisonError::into_inner);
    let set = set.clone()?;
    outside_repository(&set, path)
}

/// The folders of `search` that a program which works in `path` may be looked for in. One of its
/// repository could hold any program, and a relative one leads there. None if no folder is left.
pub fn outside_repository(search: &OsStr, path: &Path) -> Option<OsString> {
    let path = canonical_path(path).unwrap_or_else(|_| path.to_owned());
    let (root, main) = checkout_around(&path).unwrap_or_else(|| (path.clone(), path.clone()));
    let inside = |dir: &Path| {
        dir.starts_with(&root)
            || dir.starts_with(&main)
            // Another worktree has files of the repository too.
            || checkout_around(dir).is_some_and(|(_, of)| of == main)
    };
    let outside = |dir: &Path| canonical_path(dir).is_ok_and(|dir| !inside(&dir));
    let dirs = env::split_paths(search).filter(|dir| dir.is_absolute() && outside(dir));
    env::join_paths(dirs).ok().filter(|dirs| !dirs.is_empty())
}

/// The checkout that `path` is in, and the main one of its repository or a bare repository.
fn checkout_around(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let root = path.ancestors().find(|dir| dir.join(".git").exists())?;
    // In a linked worktree and a submodule this file leads to the checkout they belong to.
    let main = fs::read_to_string(root.join(".git")).ok().and_then(|text| {
        let data = root.join(text.strip_prefix("gitdir: ")?.trim_end());
        let main = match data.ancestors().find(|dir| dir.ends_with(".git")) {
            Some(data) => data.parent()?,
            None => (data.parent().filter(|dir| dir.ends_with("worktrees"))?).parent()?,
        };
        canonical_path(main).ok()
    });
    let main = main.unwrap_or_else(|| root.to_owned());
    Some((root.to_owned(), main))
}

/// Git, to work in `path`. What it starts itself is looked for on the PATH that was set.
pub fn git_program(path: &Path) -> Command {
    let search = search_path(path);
    let found = search.as_deref().and_then(|search| locate("git", search));
    let mut command = Command::new(found.unwrap_or_else(|| "git".into()));
    lend(&mut command, search);
    command
}

fn lend(command: &mut Command, search: Option<OsString>) {
    let agent = SSH_AGENT.read().unwrap_or_else(PoisonError::into_inner);
    let set = [("PATH", search), ("SSH_AUTH_SOCK", agent.clone())];
    command.envs(set.into_iter().filter_map(|(name, set)| Some((name, set?))));
}

/// Waits for the login shell, for a Git that asks a server. An error once `stopped` says so.
pub(crate) fn await_shell(stopped: impl Fn() -> bool) -> io::Result<()> {
    let (read, was_read) = mpsc::channel();
    std::thread::spawn(move || {
        crate::accounts::gh_sign_in::await_shell();
        let _ = read.send(());
    });
    while was_read.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
        if stopped() {
            return Err(ErrorKind::Interrupted.into());
        }
    }
    Ok(())
}

/// For a Git that asks a server: what the login shell says about helpers and keys, also if that is
/// still being read. So never on the thread that draws.
pub(crate) fn lend_what_the_shell_says(command: &mut Command, path: &Path) {
    crate::accounts::gh_sign_in::await_shell();
    lend(command, search_path(path));
}

pub(super) fn git(path: &Path) -> Command {
    git_at(path, path)
}

/// [`git`] for what is at `path`, which it finds at `seen` once it runs.
pub(super) fn git_at(path: &Path, seen: &Path) -> Command {
    let mut command = git_program(path);
    command
        .arg("-C")
        .arg(seen)
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    // A fork started from a Git hook must operate on the selected checkout.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_SHALLOW_FILE",
    ] {
        command.env_remove(key);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

/// What the Git of `command` says, unless it has not ended within `limit`: then it is stopped.
pub fn output_within(command: &mut Command, limit: Duration) -> io::Result<Output> {
    finish(command, limit, GRACE)?.map_err(|_| {
        io::Error::new(
            ErrorKind::TimedOut,
            format!("Git did not answer within {limit:?}."),
        )
    })
}

/// The same with the child that was stopped, which may not have ended for all that.
pub(crate) fn finish(
    command: &mut Command,
    limit: Duration,
    grace: Duration,
) -> io::Result<Result<Output, Child>> {
    use crate::index::remote::{ended_within, stop};
    // Files, not pipes: Git can then be waited for, and stopped, without reading along.
    let (mut out, mut err) = (tempfile::tempfile()?, tempfile::tempfile()?);
    command.stdout(out.try_clone()?).stderr(err.try_clone()?);
    // Whatever it starts is stopped with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command.spawn()?;
    let Some(status) = ended_within(&mut child, limit)? else {
        stop(&mut child, grace);
        return Ok(Err(child));
    };
    let read = |file: &mut fs::File| -> io::Result<Vec<u8>> {
        let mut bytes = vec![];
        file.rewind()?;
        file.read_to_end(&mut bytes).map(|_| bytes)
    };
    Ok(Ok(Output {
        status,
        stdout: read(&mut out)?,
        stderr: read(&mut err)?,
    }))
}

pub(super) fn checked(output: Output) -> io::Result<Vec<u8>> {
    if !output.status.success() {
        // A merge names its conflicts on standard output only.
        let reason = if output.stderr.trim_ascii().is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(io::Error::other(format!(
            "Git {}: {}",
            output.status,
            String::from_utf8_lossy(reason).trim_end()
        )));
    }
    Ok(output.stdout)
}

fn utf8(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

pub(super) fn git_line(bytes: &[u8]) -> io::Result<&str> {
    let text = utf8(bytes)?;
    Ok(text.strip_suffix('\n').unwrap_or(text))
}

pub(crate) fn root(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut asked = git(path);
    asked.args(["rev-parse", "--show-toplevel"]);
    let output = match reach::output(path, &mut asked) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            for parent in path.ancestors() {
                if parent.join(".git").try_exists()? {
                    return Err(io::Error::new(
                        ErrorKind::NotFound,
                        "Git is required to open a checkout",
                    ));
                }
            }
            return Ok(None);
        }
        result => result?,
    };
    if !output.status.success()
        && output
            .stderr
            .starts_with(b"fatal: not a git repository (or any")
    {
        return Ok(None);
    }
    if output
        .stderr
        .trim_ascii_end()
        .ends_with(b"must be run in a work tree")
    {
        return Err(invalid(format!(
            "{} is a bare repository or inside a .git folder, and has no files to work on. Choose a checkout or a worktree of it.",
            path.display()
        )));
    }
    Ok(Some(canonical_path(Path::new(git_line(&checked(
        output,
    )?)?))?))
}

/// Whether the folder is a bare repository by what is in it, without asking Git.
pub fn is_bare(path: &Path) -> bool {
    // It can be a link to a branch, which is no file while Git has that packed.
    path.join("HEAD")
        .symlink_metadata()
        .is_ok_and(|head| !head.is_dir())
        && path.join("objects").is_dir()
        && path.join("refs").is_dir()
        && !path.join(".git").exists()
}

/// Where Git keeps the data of the repository at `project`. A bare one is all data.
pub fn git_folder(project: &Path) -> PathBuf {
    if is_bare(project) {
        project.to_owned()
    } else {
        project.join(".git")
    }
}

/// What a project's folder is called. A bare repository in `.git` or `.bare` goes by the folder
/// around it.
pub(crate) fn folder_name(project: &Path) -> Option<&OsStr> {
    let name = project.file_name()?;
    if name == ".git" || name == ".bare" {
        project.parent()?.file_name()
    } else {
        Some(name)
    }
}

/// The bare repository that `path` is, is inside of, or names in its `.git` file. None in a
/// worktree of it.
pub(crate) fn bare_around(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut asked = git(path);
    asked.args(["rev-parse", "--is-bare-repository", "--git-common-dir"]);
    let output = match reach::output(path, &mut asked) {
        // [`root`] says why, as it does for all else that Git refuses here.
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        output => output?,
    };
    match output.stdout.strip_prefix(b"true\n") {
        Some(common) if output.status.success() => {
            let common = common.strip_suffix(b"\n").unwrap_or(common);
            canonical_path(&path.join(git_path(common))).map(Some)
        }
        _ => Ok(None),
    }
}

/// Where the project of `path` is: its main checkout, or a bare repository, which has none.
pub(crate) fn project_root(path: &Path) -> io::Result<Option<PathBuf>> {
    let found = match bare_around(path)? {
        Some(bare) => Some(bare),
        None => root(path)?.map(primary_root).transpose()?,
    };
    if let Some(bare) = found.as_deref().filter(|found| is_bare(found)) {
        own_files(bare)?;
    }
    Ok(found)
}

/// Refuses a bare repository that is among the tracked files of a checkout. Git takes in no
/// `.git` folder, but all of a bare repository, with hooks and settings that start programs.
fn own_files(bare: &Path) -> io::Result<()> {
    // Not only the folder around it: that can be such a repository too, which tracks nothing.
    let around = bare.ancestors().skip(1);
    for checkout in around.filter(|dir| dir.join(".git").exists()) {
        // Git compares names byte by byte, and the disk may not. So each is looked at there.
        let heads = git(checkout)
            .args(["ls-files", "-z", "--", ":(glob,icase)**/HEAD"])
            .output()?;
        let here = |head: &[u8]| {
            let folder = checkout.join(git_path(head)).parent().map(canonical_path);
            matches!(folder, Some(Ok(folder)) if folder == bare)
        };
        // It fails where `.git` leads to a bare repository, which has no files.
        if heads.status.success() && heads.stdout.split(|byte| *byte == 0).any(here) {
            return Err(invalid(format!(
                "{} is among the files of another repository, which could make Git start programs. Clone it to another place and add the clone.",
                bare.display()
            )));
        }
    }
    Ok(())
}

/// The main checkout of the repository that `checkout` belongs to, or the bare repository.
pub(crate) fn primary_root(checkout: PathBuf) -> io::Result<PathBuf> {
    if !checkout.join(".git").is_file() {
        return Ok(checkout);
    }
    let git_path = |arg| -> io::Result<PathBuf> {
        let out = checked(git(&checkout).args(["rev-parse", arg]).output()?)?;
        canonical_path(&checkout.join(git_line(&out)?))
    };
    let common = git_path("--git-common-dir")?;
    if common == git_path("--git-dir")? {
        return Ok(checkout);
    }
    let mut why = None;
    if common.file_name() == Some(OsStr::new(".git"))
        && let Some(primary) = common.parent()
    {
        match root(primary) {
            Ok(found) if found.as_deref() == Some(primary) => return Ok(primary.to_owned()),
            Ok(_) => (),
            Err(e) => why = Some(e),
        }
    }
    if bare_around(&common)?.as_ref() == Some(&common) {
        return Ok(common);
    }
    Err(why.unwrap_or_else(|| {
        invalid(
            "Register the primary working directory for this linked checkout with a separate Git directory.",
        )
    }))
}

pub(crate) fn inside_git_dir(path: &Path) -> io::Result<bool> {
    let out = git(path)
        .args(["rev-parse", "--is-inside-git-dir"])
        .output()?;
    Ok(out.status.success() && git_line(&out.stdout)? == "true")
}

fn verify_checkout(project: &Project) -> io::Result<()> {
    if project.is_bare() && bare_around(&project.path)?.as_ref() == Some(&project.path) {
        return Ok(());
    }
    if project.kind != ProjectKind::Git || root(&project.path)?.as_ref() != Some(&project.path) {
        return Err(invalid(format!(
            "Expected a Git checkout at {}",
            project.path.display()
        )));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn git_path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(bytes).into()
}
#[cfg(not(unix))]
pub(super) fn git_path(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).into_owned().into()
}

pub fn workspaces(project: &Project) -> io::Result<Vec<Workspace>> {
    checkouts(project).map(|(rows, _, _)| rows)
}

/// The workspaces, and apart from them the worktrees whose path is not UTF-8: the catalog and
/// the clients cannot name those exactly. Then whether the folder of another one is not there.
pub fn checkouts(project: &Project) -> io::Result<(Vec<Workspace>, Vec<PathBuf>, bool)> {
    reach::answers(&project.path)?;
    if project.kind == ProjectKind::Folder {
        let row = Workspace {
            path: directory(&project.path)?,
            branch: None,
            head: None,
            is_main: true,
        };
        return Ok((vec![row], Vec::new(), false));
    }
    verify_checkout(project)?;
    let ask = |args: &[&str]| reach::output(&project.path, git(&project.path).args(args));
    let output = ask(&["worktree", "list", "--porcelain", "-z"])?;
    let legacy = !output.status.success() && utf8(&output.stderr)?.contains("unknown switch `z'");
    let (bytes, separator) = if legacy {
        (checked(ask(&["worktree", "list", "--porcelain"])?)?, b'\n')
    } else {
        (checked(output)?, b'\0')
    };
    let mut result = Vec::new();
    let mut unnamed = Vec::new();
    let mut absent = false;
    let mut fields = bytes.split(|byte| *byte == separator);
    let mut is_main = true;
    while let Some(first) = fields.next() {
        if first.is_empty() {
            continue;
        }
        let path = first
            .strip_prefix(b"worktree ")
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "Malformed Git worktree path"))?;
        let mut row = Workspace {
            path: git_path(path),
            branch: None,
            head: None,
            is_main,
        };
        let mut skip = false;
        for field in fields.by_ref().take_while(|field| !field.is_empty()) {
            let field = &*String::from_utf8_lossy(field);
            if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                row.branch = Some(branch.to_owned());
            } else if let Some(head) = field.strip_prefix("HEAD ") {
                if !head.bytes().all(|c| c == b'0') {
                    row.head = Some(head.to_owned());
                }
            } else if field == "bare" || field == "prunable" || field.starts_with("prunable ") {
                skip = true;
            } else if legacy
                && !matches!(field, "locked" | "detached")
                && !field.starts_with("locked ")
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "Ambiguous pathname in legacy Git worktree listing. Use Git 2.36 or newer.",
                ));
            }
        }
        is_main = false;
        // Git takes a locked one for present, as it does one that is an empty folder now.
        if !row.is_main && matches!(row.path.join(".git").try_exists(), Ok(false)) {
            absent = true;
        } else if !skip && row.path.try_exists()? {
            if row.is_main && project.path.join(".git").is_file() {
                let git_dir = checked(ask(&["rev-parse", "--absolute-git-dir"])?)?;
                if canonical_path(&row.path)? == canonical_path(Path::new(git_line(&git_dir)?))? {
                    row.path.clone_from(&project.path);
                }
            }
            row.path = canonical_path(&row.path)?;
            if row.path.to_str().is_some() {
                result.push(row);
            } else {
                unnamed.push(row.path);
            }
        }
    }
    Ok((result, unnamed, absent))
}

pub(super) fn check_branch(path: &Path, branch: &str) -> io::Result<()> {
    if branch.is_empty() || branch.starts_with('-') || branch == "HEAD" {
        return Err(invalid("Expected a local Git branch name"));
    }
    checked(
        git(path)
            .args(["check-ref-format", &format!("refs/heads/{branch}")])
            .output()?,
    )
    .map_err(|_| invalid(format!("Invalid Git branch name: {branch}")))?;

    Ok(())
}

pub fn create_worktree(
    project: &Project,
    branch: &str,
    destination: &Path,
) -> io::Result<Workspace> {
    add_worktree(
        &crate::default_profile_dir()?,
        project,
        branch,
        destination,
        false,
        Start::New("HEAD"),
        None,
        Files::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add_worktree(
    profile: &Path,
    project: &Project,
    branch: &str,
    destination: &Path,
    choose_available: bool,
    start: Start<'_>,
    parent_plan: Option<&crate::lineage::CreateParent>,
    files: Files<'_>,
) -> io::Result<Workspace> {
    verify_checkout(project)?;
    check_branch(&project.path, branch)?;
    // Orca's Existing branch: one the repository has, checked out as it is.
    let existing = matches!(start, Start::Existing);
    let dest = std::path::absolute(destination)?;
    let parent = directory(
        dest.parent()
            .ok_or_else(|| invalid("Expected a new worktree directory"))?,
    )?;
    let dest = parent.join(
        dest.file_name()
            .ok_or_else(|| invalid("Expected a new worktree directory"))?,
    );
    if dest.to_str().is_none() {
        return Err(invalid("Worktree paths must be valid UTF-8"));
    }
    if dest
        .components()
        .any(|c| crate::spelling::is_git(c.as_os_str()))
    {
        return Err(invalid("A worktree cannot be placed inside Git metadata"));
    }
    if inside_git_dir(&parent)? {
        return Err(invalid("A worktree cannot be placed inside Git metadata"));
    }
    let resolved = match start {
        Start::Existing => {
            let found = git(&project.path)
                .args(["rev-parse", "--verify", "--quiet"])
                .arg(format!("refs/heads/{branch}"))
                .output()?;
            if !found.status.success() {
                return Err(invalid(format!("No local branch is named {branch}")));
            }
            git_line(&found.stdout)?.trim_end_matches('\r').to_owned()
        }
        Start::New(base) => super::repo_settings::resolve_base(project, base)?,
        Start::Fork(source, _) => source
            .head
            .clone()
            .ok_or_else(|| invalid("Missing fork commit"))?,
    };
    let head = resolved.as_str();
    let base = dest.file_name().unwrap().to_owned();
    let mut dest = dest;
    let _project_mutation = crate::index::activity::begin_in(profile, &project.path)?;
    let store = crate::Store::new(profile.to_owned());
    let missing = missing::missing(project)?;
    if existing && let Some(there) = missing.iter().find(|row| row.has(branch)) {
        return Err(there.refusal(&store, project)?);
    }
    let mut suffix = 1u64;
    loop {
        let there = missing.iter().find(|row| row.workspace.path == dest);
        if let Some(there) = there.filter(|_| !choose_available) {
            return Err(there.refusal(&store, project)?);
        }
        let made = match there {
            Some(_) => Err(ErrorKind::AlreadyExists.into()),
            None => fs::create_dir(&dest),
        };
        match made {
            Ok(()) => break,
            Err(e) if e.kind() == ErrorKind::AlreadyExists && choose_available => {
                suffix += 1;
                let mut name = base.clone();
                name.push(format!("-{suffix}"));
                dest.set_file_name(name);
            }
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", dest.display()))),
        }
    }
    let made = fs::File::open(&dest);
    let child_root = parent_plan
        .map(|_| crate::index::scoped::root(&dest))
        .transpose()
        .map_err(|e| {
            io::Error::other(format!(
                "Created directory {} but could not pin it: {e}. Inspect it before retrying.",
                dest.display()
            ))
        })?;
    let mut stray_branch = false;
    let mut stopped = false;
    // Held until what a failed one leaves is tidied up, so that the next finds the names free.
    let mut one_add = None;
    let has_branch = || {
        git(&project.path)
            .args(["show-ref", "--verify", "--quiet"])
            .arg(format!("refs/heads/{branch}"))
            .status()
            .map(|status| status.code() != Some(1))
    };
    let result = (|| {
        store.forget_previous(project, &dest)?;
        let _destination_mutation = crate::index::activity::begin_in(profile, &dest)?;
        let mut add = git(&project.path);
        one_add = crate::index::activity::serialize_worktree_add(
            profile,
            &project.path,
            &mut add,
            files.watch,
        )?;
        if let Start::Fork(source, identity) = start {
            // The source may have changed while another add held the gate.
            fork::verify(&store, project, source, identity)?;
            add.arg("-c")
                .arg(if cfg!(windows) {
                    "core.hooksPath=NUL"
                } else {
                    "core.hooksPath=/dev/null"
                })
                .args(["-c", "core.fsmonitor=false"])
                .env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_TERMINAL_PROMPT", "0");
        }
        // Without it all files are written first, and those outside are deleted again after it.
        let chosen = files
            .dirs
            .and_then(|dirs| adding::chosen(&project.path, head, dirs).ok());
        if let Some((_, chosen)) = &chosen {
            add.env("GIT_DIR", chosen.path());
        }
        add.args(adding::workers(&project.path))
            .args(["worktree", "add"]);
        if existing {
            add.arg("--").arg(&dest).arg(branch);
        } else {
            add.args(["-b", branch, "--"])
                .args([dest.as_os_str(), OsStr::new(head)]);
        }
        let absent = !existing && !has_branch()?;
        let output = match files.watch {
            Some(watch) => {
                watch.stopped()?;
                let output = if files.terminal {
                    let output = crate::provision::watch(&mut add, watch.stop, &mut |_| {});
                    watch.stopped().and(output)
                } else {
                    watch.run(add, project, &dest, &made)
                };
                stopped = matches!(&output, Err(e) if e.kind() == ErrorKind::Interrupted);
                stray_branch = stopped && absent;
                output
            }
            None => add.output(),
        };
        let mut output = output?;
        // Git makes the branch first, and ends with 255 when that step is what failed.
        stray_branch = absent && !output.status.success() && output.status.code() != Some(255);
        output.stderr = crate::provision::progress::without(&output.stderr);
        checked(output)
    })();
    if let Err(error) = result {
        // A failing post-checkout hook can leave a fully populated checkout and branch.
        if let Err(cleanup) = fs::remove_dir(&dest)
            && cleanup.kind() != ErrorKind::NotFound
        {
            return Err(io::Error::other(format!(
                "{error}. The destination {} remains on disk. Inspect it and branch {branch} before retrying.",
                dest.display()
            )));
        }
        if stray_branch {
            // Git took its checkout back but not the branch, which would refuse the next try.
            let gone = drop_branch(project, branch, head);
            if stopped && !gone && has_branch().unwrap_or(true) {
                return Err(io::Error::other(format!(
                    "The checkout was stopped and removed, but its new branch {branch} stays. It changed, or Git could not delete it."
                )));
            }
        }
        return Err(error);
    }
    drop(one_add);
    let workspace = Workspace {
        path: dest,
        branch: Some(branch.to_owned()),
        head: Some(head.to_owned()),
        is_main: false,
    };
    if let Some((plan, root)) = parent_plan.zip(child_root.as_ref()) {
        plan.record(&store, project,&workspace,root).map_err(|e|io::Error::other(format!("Git created branch {branch} at {}, but its parent was not recorded: {e}. Inspect this existing checkout and confirm its parent with worktree set-parent.",workspace.path.display())))?;
    }
    Ok(workspace)
}

/// Deletes a branch just made at `head`, unless it moved or another checkout is on it by now.
/// Whether it is gone.
fn drop_branch(project: &Project, branch: &str, head: &str) -> bool {
    let name = format!("refs/heads/{branch}");
    let run = |args: &[&str]| checked(git(&project.path).args(args).output()?);
    run(&["for-each-ref", "--format=%(worktreepath)", &name])
        .is_ok_and(|used| used.trim_ascii().is_empty())
        && run(&["update-ref", "-d", &name, head]).is_ok()
}

/// Removes a worktree that [`add_worktree`] just made, and its branch unless that was there
/// before. Whether the branch it made had to stay.
pub(super) fn take_back(project: &Project, made: &Workspace, existing: bool) -> io::Result<bool> {
    checked(
        git(&project.path)
            .args(["worktree", "remove", "--force", "--"])
            .arg(&made.path)
            .output()?,
    )?;
    let made = made.branch.as_ref().zip(made.head.as_ref());
    Ok(!existing && made.is_some_and(|(branch, head)| !drop_branch(project, branch, head)))
}
