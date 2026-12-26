//! Owner-invoked network operations. Only configured remote names reach Git as destinations.
pub mod force;

use super::{check_oid, checkout, repository};
use crate::{git, invalid};
use serde::Serialize;
use std::{
    io::{self, BufRead, BufReader, Read, Seek},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) fn lines(path: &Path, args: &[&str]) -> io::Result<String> {
    let out = git::git(path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            "Git could not resolve the requested repository information",
        ));
    }
    String::from_utf8(out.stdout)
        .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
        .map_err(|_| invalid("Expected UTF-8 Git metadata"))
}

fn config(path: &Path, key: &str) -> io::Result<Option<String>> {
    let out = git::git(path).args(["config", "--get", key]).output()?;
    match out.status.code() {
        Some(1) => Ok(None),
        Some(0) => Ok(Some(
            git::git_line(&out.stdout)?
                .trim_end_matches('\r')
                .to_owned(),
        )),
        _ => Err(invalid("Could not read Git configuration")),
    }
}

pub(super) fn safe_name(name: &str) -> bool {
    name.len() <= 100
        && name.split('/').all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
}

fn safe_transport(url: &str) -> bool {
    if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
        return false;
    }
    if let Some((scheme, _)) = url.split_once("://") {
        return matches!(scheme, "ssh" | "git" | "https" | "http" | "file");
    }
    // Git's <helper>::<address> syntax starts an arbitrary remote helper.
    url.split_once("::")
        .is_none_or(|(prefix, _)| prefix.contains(['/', '\\', ':']))
}

fn validate_remote(path: &Path, name: &str, push: bool) -> io::Result<()> {
    if !safe_name(name) || config(path, &format!("remote.{name}.vcs"))?.is_some() {
        return Err(invalid("Choose a configured Git transport remote by name"));
    }
    let mut args = vec!["remote", "get-url", "--all"];
    if push {
        args.push("--push");
    }
    args.extend(["--", name]);
    let urls = lines(path, &args).map_err(|_| invalid("Git remote is not configured"))?;
    let urls: Vec<_> = urls.lines().collect();
    if urls.is_empty() || urls.iter().any(|url| !safe_transport(url)) || push && urls.len() != 1 {
        return Err(invalid(
            "Choose one configured Git destination using Git, SSH, HTTP(S), or a filesystem path",
        ));
    }
    Ok(())
}

/// The refspec to fetch with where the configured ones write to local branches, as the
/// `+refs/*:refs/*` of a mirror does: that takes each branch back to where the server has it, and
/// with `--prune` it deletes those the server lacks, also one that is checked out.
fn tracking_refspec(path: &Path, remote: &str) -> io::Result<Option<String>> {
    let key = format!("remote.{remote}.fetch");
    let out = git::git(path)
        .args(["config", "--get-all", &key])
        .output()?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    let specs = git::checked(out)?;
    let to_branches = String::from_utf8_lossy(&specs)
        .lines()
        .filter_map(|spec| spec.rsplit_once(':'))
        .any(|(_, to)| match to.split_once('*') {
            Some((to, _)) => "refs/heads/".starts_with(to) || to.starts_with("refs/heads/"),
            // A name without `refs/` is a branch for Git.
            None => to.starts_with("refs/heads/") || !to.is_empty() && !to.starts_with("refs/"),
        });
    Ok(to_branches.then(|| format!("+refs/heads/*:refs/remotes/{remote}/*")))
}

// Some older worktrees store a configured URL in branch.<name>.remote.
fn configured_name(path: &Path, value: String) -> io::Result<String> {
    if safe_name(&value) || value == "." {
        return Ok(value);
    }
    let names = lines(path, &["remote"])?;
    for name in names.lines().filter(|n| safe_name(n)) {
        for mode in [
            &["remote", "get-url", "--all", "--"][..],
            &["remote", "get-url", "--push", "--all", "--"][..],
        ] {
            let mut args = mode.to_vec();
            args.push(name);
            if lines(path, &args)?.lines().any(|url| url == value) {
                return Ok(name.into());
            }
        }
    }
    Err(invalid(
        "Configured target does not match a named Git remote",
    ))
}

pub(super) fn branch(path: &Path) -> io::Result<String> {
    let value = lines(path, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    git::check_branch(path, &value)?;
    Ok(value)
}

/// Stable, credential-free text for a rejected fast-forward-only pull.
pub const PULL_DIVERGED: &str = "Pull needs a Git pull policy for divergent branches.";

/// Match Git's own final diagnostic under LC_ALL=C. Remote output may include
/// credentials or arbitrary text, so discard it without returning or logging
/// any bytes. Drain long lines with bounded memory to avoid blocking Git.
fn refused_fast_forward(mut input: impl BufRead) -> io::Result<bool> {
    const LIMIT: u64 = 256;
    let mut line = Vec::new();
    let mut refused = false;
    loop {
        line.clear();
        let n = input.by_ref().take(LIMIT).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(refused);
        }
        if n as u64 == LIMIT && !line.ends_with(b"\n") {
            input.skip_until(b'\n')?;
            refused = false;
            continue;
        }
        match line.trim_ascii() {
            b"" => {}
            b"fatal: Not possible to fast-forward, aborting."
            | b"fatal: Need to specify how to reconcile divergent branches." => refused = true,
            _ => refused = false,
        }
    }
}

/// The parts of a transfer that wait for its server. Only those can be stopped.
#[derive(Default)]
pub struct Online {
    waiting: AtomicBool,
    stopped: AtomicBool,
}

impl Online {
    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::Relaxed)
    }

    /// Ends the transfer as soon as it waits for its server.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// Runs `cmd` until it ends or is stopped with whatever it started.
    fn finish(&self, mut cmd: Command) -> io::Result<ExitStatus> {
        if self.stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        self.waiting.store(true, Ordering::Relaxed);
        let ended = loop {
            match child.try_wait() {
                Ok(None) if self.stopped() => {
                    stop(&mut child);
                    break Err(io::ErrorKind::Interrupted.into());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Ok(Some(status)) => break Ok(status),
                Err(error) => break Err(error),
            }
        };
        self.waiting.store(false, Ordering::Relaxed);
        #[cfg(test)]
        pull_policy_tests::ENDED.with_borrow(|then| then.iter().for_each(|then| then()));
        ended
    }

    /// [`lines`] for a Git that asks a server.
    fn lines(&self, path: &Path, args: &[&str]) -> io::Result<String> {
        let mut out = tempfile::tempfile()?;
        let mut cmd = git::git(path);
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .args(args)
            .stdout(out.try_clone()?)
            .stderr(Stdio::null());
        let ended = self.finish(cmd)?;
        if !ended.success() {
            return Err(io::Error::other(format!(
                "Git {} failed ({ended})",
                args[0]
            )));
        }
        out.rewind()?;
        let mut text = String::new();
        out.take(1024 * 1024).read_to_string(&mut text)?;
        Ok(text.trim_end_matches(['\r', '\n']).to_owned())
    }
}

/// How things are after a push that was stopped: a server moves the branch in one step, and can do
/// so after it has all commits.
fn push_stopped(branch: &str, remote: &str) -> String {
    format!(
        "The push was stopped. {branch} on {remote} is as it was or has all your commits, never a part of them. Fetch to see which."
    )
}

fn run(path: &Path, args: &[&str]) -> io::Result<()> {
    run_with(path, args, None)
}

fn run_with(path: &Path, args: &[&str], online: Option<&Online>) -> io::Result<()> {
    let mut cmd = git::git(path);
    // This very repository can be read by a user who allows no remote that is a folder. Hooks get
    // the setting too, so nobody else has it changed.
    if args.contains(&".") {
        let set = match config(path, "protocol.file.allow")? {
            None => config(path, "protocol.allow")?,
            set => set,
        };
        if set.is_some_and(|set| set.eq_ignore_ascii_case("never")) {
            cmd.args(["-c", "protocol.file.allow=user"]);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .args(args)
        .stdout(Stdio::null());
    let ok = if args.contains(&"--ff-only") {
        let mut child = cmd.stderr(Stdio::piped()).spawn()?;
        let denied = refused_fast_forward(BufReader::new(child.stderr.take().unwrap()));
        let status = child.wait()?;
        if !status.success() && denied.unwrap_or(false) {
            return Err(io::Error::other(PULL_DIVERGED));
        }
        status
    } else {
        cmd.stderr(Stdio::null());
        match online {
            Some(online) => online.finish(cmd)?,
            None => cmd.status()?,
        }
    };
    if !ok.success() {
        return Err(io::Error::other(format!(
            "Git {} failed ({ok}). Check the configured destination, credentials, branch history and local status.",
            args[0]
        )));
    }
    Ok(())
}

/// [`run`] for a Git nobody watches: a question it would ask fails it, and past `limit` it is
/// stopped with whatever it started.
fn run_within(path: &Path, args: &[&str], limit: Duration) -> io::Result<()> {
    let mut cmd = git::git(path);
    cmd.env("GCM_INTERACTIVE", "never").stdout(Stdio::null());
    // Empty turns the password dialogs off. A program the user named can answer on its own.
    for key in ["GIT_ASKPASS", "SSH_ASKPASS"] {
        if std::env::var_os(key).is_none() {
            cmd.env(key, "");
        }
    }
    finish_within(cmd, args, limit)
}

/// [`run`] and [`lines`] for a Git the user waits for in the window: past `limit` it is stopped
/// with whatever it started.
fn lines_within(path: &Path, args: &[&str], limit: Duration) -> io::Result<String> {
    let mut out = tempfile::tempfile()?;
    let mut cmd = git::git(path);
    cmd.stdout(out.try_clone()?);
    finish_within(cmd, args, limit)?;
    out.rewind()?;
    let mut text = String::new();
    out.take(1024 * 1024).read_to_string(&mut text)?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

fn finish_within(mut cmd: Command, args: &[&str], limit: Duration) -> io::Result<()> {
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn()?;
    let Some(status) = ended_within(&mut child, limit)? else {
        stop(&mut child);
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("Git {} took longer than {limit:?}", args[0]),
        ));
    };
    if !status.success() {
        return Err(io::Error::other(format!(
            "Git {} failed ({status}). Check the configured destination, credentials and network.",
            args[0]
        )));
    }
    Ok(())
}

pub(crate) fn ended_within(
    child: &mut Child,
    limit: Duration,
) -> io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + limit;
    loop {
        let status = child.try_wait()?;
        if status.is_some() || Instant::now() >= deadline {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Stops a child that leads its own process group, and the group with it.
pub(crate) fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        let group = -(child.id() as i32);
        // SAFETY: the child is not reaped yet, so its group id is still its own.
        unsafe { libc::kill(group, libc::SIGTERM) };
        // Asked first, Git removes its lock files.
        if matches!(ended_within(child, Duration::from_secs(2)), Ok(Some(_))) {
            return;
        }
        // SAFETY: as above.
        unsafe { libc::kill(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[derive(Clone, Copy)]
pub enum Operation {
    Fetch,
    Pull { ff_only: bool },
    Push { force_with_lease: bool },
}

#[derive(Serialize)]
pub struct Target {
    pub remote: String,
    pub branch: Option<String>,
}

fn tracking(path: &Path, name: &str) -> io::Result<(Option<String>, Option<String>)> {
    let remote = config(path, &format!("branch.{name}.remote"))?
        .map(|r| configured_name(path, r))
        .transpose()?;
    let merge = config(path, &format!("branch.{name}.merge"))?
        .and_then(|s| s.strip_prefix("refs/heads/").map(str::to_owned));
    Ok((remote, merge))
}

pub(crate) fn fetch_base(
    profile: &Path,
    path: &Path,
    remote: &str,
    branch: &str,
    limit: Option<Duration>,
) -> io::Result<String> {
    repository(path)?;
    validate_remote(path, remote, false)?;
    git::check_branch(path, branch)?;
    let reference = format!("refs/remotes/{remote}/{branch}");
    let refspec = format!("refs/heads/{branch}:{reference}");
    fetch_one(profile, path, remote, &refspec, limit)?;
    Ok(reference)
}

/// With a `limit` the fetch runs hidden, as [`run_within`] does.
fn fetch_one(
    profile: &Path,
    path: &Path,
    remote: &str,
    refspec: &str,
    limit: Option<Duration>,
) -> io::Result<()> {
    let _mutation = super::activity::begin_in(profile, path)?;
    let args = [
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
        "--refmap=",
        "--",
        remote,
        refspec,
    ];
    match limit {
        Some(limit) => run_within(path, &args, limit),
        None => run(path, &args),
    }
}

/// Fetch one advertised pull/merge request head and return its exact commit.
pub fn review_head(
    profile: &Path,
    path: &Path,
    remote: &str,
    kind: &str,
    number: std::num::NonZeroU32,
) -> io::Result<(String, String)> {
    use sha2::{Digest, Sha256};
    let collection = match kind {
        "pr" => "pull",
        "mr" => "merge-requests",
        _ => return Err(invalid("Choose pr or mr as the review kind")),
    };
    repository(path)?;
    validate_remote(path, remote, false)?;
    let url = || lines(path, &["remote", "get-url", "--", remote]);
    let origin = url()?;
    let identity = Sha256::digest(format!("{remote}\0{origin}").as_bytes());
    let reference = format!("refs/ruca/reviews/{identity:x}/{collection}/{number}");
    let refspec = format!("+refs/{collection}/{number}/head:{reference}");
    fetch_one(profile, path, remote, &refspec, None)?;
    if url()? != origin {
        return Err(invalid("The review remote changed during the fetch"));
    }
    let commit = lines(
        path,
        &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
    )?;
    check_oid(&commit)?;
    Ok((reference, commit))
}

/// Refresh only the remote-tracking branch selected as a creation base.
pub(crate) fn refresh_base(
    profile: &Path,
    project: &crate::Project,
    base: &str,
    limit: Option<Duration>,
) -> io::Result<(String, String, &'static str)> {
    use crate::repo_settings::resolve_base;
    let path = &project.path;
    let full = base.strip_prefix("refs/remotes/");
    let short = full.unwrap_or(base);
    let names = lines(path, &["remote"])?;
    let tracking = names
        .lines()
        .filter_map(|name| Some((name, short.strip_prefix(name)?.strip_prefix('/')?)))
        .max_by_key(|(name, _)| name.len());
    let local = |reference: &str| -> io::Result<(String, String, &'static str)> {
        Ok((
            reference.to_owned(),
            resolve_base(project, reference)?,
            "local",
        ))
    };
    if base.starts_with("refs/") && full.is_none() || base == "HEAD" || check_oid(base).is_ok() {
        return local(base);
    }
    let (remote, branch) = match tracking {
        Some((remote, branch)) => {
            let reference = format!("refs/remotes/{remote}/{branch}");
            // A same-spelled local branch is usable when this tracking ref has never existed.
            if full.is_none()
                && resolve_base(project, &reference).is_err()
                && resolve_base(project, &format!("refs/heads/{base}")).is_ok()
            {
                return local(&format!("refs/heads/{base}"));
            }
            (remote, branch)
        }
        None if full.is_some() => {
            return Err(invalid(
                "The remote for this worktree base is not configured",
            ));
        }
        None => {
            if let Ok(prepared) = local(base) {
                return Ok(prepared);
            }
            ("origin", base)
        }
    };
    let tracking_ref = format!("refs/remotes/{remote}/{branch}");
    // origin/HEAD is normally symbolic. Fetch the actual branch, never into the alias.
    let symbolic = git::git(path)
        .args(["symbolic-ref", "--quiet", &tracking_ref])
        .output()?;
    let branch = match symbolic.status.code() {
        Some(0) => git::git_line(&symbolic.stdout)?
            .trim_end_matches('\r')
            .strip_prefix(&format!("refs/remotes/{remote}/"))
            .ok_or_else(|| invalid("Tracking base points outside this remote"))?,
        Some(1) => branch,
        _ => return Err(invalid("Could not inspect the remote-tracking reference")),
    };
    let reference = format!("refs/remotes/{remote}/{branch}");
    let fetched = fetch_base(profile, path, remote, branch, limit);
    match (fetched, resolve_base(project, &reference)) {
        (Ok(_), result) => Ok((reference, result?, "fetched")),
        (Err(_), Ok(cached)) => Ok((reference, cached, "cached")),
        (Err(error), Err(_)) => Err(error),
    }
}

/// Where a transfer of `current` goes: the remote, its branch, and whether that is another
/// local branch.
fn destination(
    path: &Path,
    current: &str,
    push: bool,
    selected: Option<&str>,
    selected_branch: Option<&str>,
) -> io::Result<(String, String, bool)> {
    let (tracked, merge) = if selected.is_some() {
        (None, None)
    } else {
        tracking(path, current)?
    };
    let configured = if selected.is_some() {
        None
    } else if push {
        config(path, &format!("branch.{current}.pushRemote"))?
            .or(config(path, "remote.pushDefault")?)
            .map(|r| configured_name(path, r))
            .transpose()?
            .or(tracked.clone())
    } else {
        tracked.clone()
    };
    let mut remote = selected.or(configured.as_deref()).unwrap_or("origin");
    let mut dest = selected_branch.unwrap_or(current);
    if selected.is_none() && selected_branch.is_none() {
        if let Some(ref m) = merge {
            let base = config(path, &format!("branch.{current}.base"))?;
            let is_base = base.as_ref().is_some_and(|b| {
                b == &format!("{remote}/{m}") || b == &format!("refs/remotes/{remote}/{m}")
            });
            if push {
                if is_base
                    || m != current && (remote == "origin" || Some(remote) != tracked.as_deref())
                {
                    remote = "origin";
                } else {
                    dest = m;
                }
            } else if !is_base {
                let same_name = format!("refs/remotes/origin/{current}");
                if remote == "origin"
                    && m != current
                    && lines(path, &["rev-parse", "--verify", &same_name]).is_ok()
                {
                    dest = current;
                } else {
                    dest = m;
                }
            }
        }
        if remote == "." && push {
            remote = "origin";
        }
    }
    git::check_branch(path, dest)?;
    let local_tracking =
        remote == "." && !push && selected.is_none() && tracked.as_deref() == Some(".");
    Ok((remote.to_owned(), dest.to_owned(), local_tracking))
}

/// The checked-out branch, and where `transfer` would push it.
pub(crate) fn push_target(path: &Path) -> io::Result<(String, String, String)> {
    let current = branch(path).map_err(|_| invalid("Check out a branch first."))?;
    let (remote, dest, _) = destination(path, &current, true, None, None)?;
    Ok((current, remote, dest))
}

/// Push exactly this commit to this branch of origin, whatever is checked out by now.
pub(crate) fn push_commit(path: &Path, commit: &str, branch: &str) -> io::Result<()> {
    checkout(path)?;
    check_oid(commit)?;
    git::check_branch(path, branch)?;
    let _mutation = super::activity::begin(path)?;
    super::activity::no_am(path, "pushing")?;
    validate_remote(path, "origin", true)?;
    let destination = format!("refs/heads/{branch}");
    run(
        path,
        &[
            "push",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--",
            "origin",
            &format!("{commit}:{destination}"),
        ],
    )?;
    set_upstream(path, branch, "origin", &destination);
    Ok(())
}

/// Git sets no upstream for a commit. The branch is published even if noting it fails.
fn set_upstream(path: &Path, branch: &str, remote: &str, destination: &str) {
    for (key, value) in [("remote", remote), ("merge", destination)] {
        let key = format!("branch.{branch}.{key}");
        let _ = lines(path, &["config", "--replace-all", &key, value]);
    }
}

pub fn transfer(
    path: &Path,
    op: Operation,
    selected: Option<&str>,
    selected_branch: Option<&str>,
) -> io::Result<Target> {
    transfer_online(path, op, selected, selected_branch, None)
}

/// [`transfer`] that `online` can stop while it waits for the server: a fetch, a push, and of a
/// fast-forward pull its fetch. The error is then of the kind `Interrupted` and says how things
/// are.
pub fn transfer_online(
    path: &Path,
    op: Operation,
    selected: Option<&str>,
    selected_branch: Option<&str>,
    online: Option<&Online>,
) -> io::Result<Target> {
    let stopped = |told: &str| io::Error::new(io::ErrorKind::Interrupted, told);
    let run_online = |args: &[&str], told: &str| match run_with(path, args, online) {
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(stopped(told)),
        // It ended first, but what is to follow the fetch does not begin.
        Ok(()) if args[0] == "fetch" && online.is_some_and(Online::stopped) => Err(stopped(told)),
        done => done,
    };
    checkout(path)?;
    let _mutation = super::activity::begin(path)?;
    let current = branch(path);
    if matches!(op, Operation::Fetch) {
        let tracked = match current {
            _ if selected.is_some() => None,
            Ok(name) => tracking(path, &name)?.0,
            Err(_) => None,
        };
        let remote = selected
            .or(tracked.as_deref().filter(|r| *r != "."))
            .unwrap_or("origin");
        validate_remote(path, remote, false)?;
        if let Some(name) = selected_branch {
            git::check_branch(path, name)?;
        }
        let refspec = tracking_refspec(path, remote)?;
        let mut args = vec!["fetch", "--prune", "--no-recurse-submodules"];
        args.extend(refspec.is_some().then_some("--refmap="));
        args.extend(["--", remote]);
        args.extend(refspec.as_deref());
        run_online(
            &args,
            "The fetch was stopped. Your files and local branches are as they were.",
        )?;
        return Ok(Target {
            remote: remote.into(),
            branch: None,
        });
    }
    let current =
        current.map_err(|_| invalid("Select a local branch before pulling or pushing"))?;
    let push = matches!(op, Operation::Push { .. });
    super::activity::no_am(path, if push { "pushing" } else { "pulling" })?;
    let (remote, dest, local_tracking) =
        destination(path, &current, push, selected, selected_branch)?;
    let (remote, dest) = (remote.as_str(), dest.as_str());
    if !local_tracking {
        validate_remote(path, remote, push)?;
    }
    match op {
        Operation::Pull { ff_only } => {
            let refmap = tracking_refspec(path, remote)?.map(|spec| format!("--refmap={spec}"));
            let mut args = vec!["pull", "--no-recurse-submodules"];
            // Only the fetch leaves the files alone, so it goes first and can be stopped. The pull
            // is then from this repository, and does the rest as the user's configuration says.
            let mut from = [remote, dest];
            let fetched;
            if ff_only && online.is_some() {
                let mut args = vec!["fetch", "--no-recurse-submodules"];
                args.extend(refmap.as_deref());
                args.extend(["--", remote, dest]);
                run_online(
                    &args,
                    "The pull was stopped while it was fetching. Your files and local branches are as they were.",
                )?;
                // By its ID, as another fetch can write the file anew.
                fetched = lines(path, &["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
                check_oid(&fetched)?;
                from = [".", &fetched];
            } else {
                args.extend(refmap.as_deref());
            }
            if ff_only {
                args.push("--ff-only");
            } else if config(path, &format!("branch.{current}.rebase"))?.is_none()
                && config(path, "pull.rebase")?.is_none()
                && config(path, "pull.ff")?.is_none()
            {
                args.push("--no-rebase");
            }
            args.push("--");
            args.extend(from);
            run(path, &args)?;
        }
        Operation::Push { force_with_lease } => {
            let destination = format!("refs/heads/{dest}");
            let refspec = format!("HEAD:{destination}");
            let mut args = vec![
                "push",
                "--set-upstream",
                "--no-follow-tags",
                "--recurse-submodules=no",
            ];
            let lease;
            if force_with_lease {
                let oid = lines(
                    path,
                    &[
                        "rev-parse",
                        "--verify",
                        &format!("refs/remotes/{remote}/{dest}^{{commit}}"),
                    ],
                )
                .map_err(|_| invalid("Fetch the destination branch before using a force lease"))?;
                check_oid(&oid)?;
                lease = format!("--force-with-lease={destination}:{oid}");
                args.push(&lease);
            }
            args.extend(["--", remote, &refspec]);
            run_online(&args, &push_stopped(dest, remote))?;
        }
        Operation::Fetch => unreachable!(),
    }
    Ok(Target {
        remote: remote.into(),
        branch: Some(dest.into()),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkSync {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    pub origin_remote: &'static str,
    pub upstream_remote: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    pub ahead: u64,
    pub behind: u64,
}
impl ForkSync {
    fn blocked(mut self, reason: &'static str) -> Self {
        self.reason = Some(reason);
        self
    }
}

/// The two ends of [`sync_fork`]: the GitHub repository `upstream` is, and the one that takes
/// pushes to `origin`.
#[derive(Clone, PartialEq, Eq)]
pub struct Fork {
    pub upstream: String,
    /// As `owner/repository`, after the name of a host other than GitHub, or `origin` where the
    /// host is not a known one.
    pub origin: String,
}

/// None if the remotes of the checkout are not those of a fork on GitHub.
pub fn fork(path: &Path) -> io::Result<Option<Fork>> {
    repository(path)?;
    let remotes = lines(path, &["remote"])?;
    if !["origin", "upstream"]
        .iter()
        .all(|name| remotes.lines().any(|r| r == *name))
    {
        return Ok(None);
    }
    let url = lines(path, &["remote", "get-url", "upstream"])?;
    let Some(("github.com", upstream)) = super::hosted::parse(&url) else {
        return Ok(None);
    };
    let url = lines(path, &["remote", "get-url", "--push", "origin"])?;
    let origin = super::hosted::parse(&url);
    if origin
        .as_ref()
        .is_some_and(|(host, slug)| *host == "github.com" && slug.eq_ignore_ascii_case(&upstream))
    {
        return Ok(None);
    }
    Ok(Some(Fork {
        upstream,
        // A URL can hold a password.
        origin: match origin {
            Some(("github.com", slug)) => slug,
            Some((host, slug)) => format!("{host}/{slug}"),
            None => "origin".into(),
        },
    }))
}

/// With a `limit` the calls to both servers end within it together. Someone at a terminal can
/// answer Git's questions there and stop it, and gives none.
pub fn sync_fork(path: &Path, expected: &str, limit: Option<Duration>) -> io::Result<ForkSync> {
    // Whether the time was up, and what that means at this point.
    let late = |error: &io::Error, told: String| {
        (error.kind() == io::ErrorKind::TimedOut).then(|| {
            let seconds = limit.unwrap_or_default().as_secs();
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("It was not done after {seconds} seconds and was stopped. {told}"),
            )
        })
    };
    let unchanged = |remote: &str| {
        format!(
            "{remote} was still being read, so nothing was pushed and nothing is lost. Try again. If there is much to fetch, or Git has something to ask you, run git fetch {remote} in a terminal first."
        )
    };
    repository(path)?;
    let Some(expected) = super::hosted::github_slug(expected) else {
        return Err(invalid("Use the expected upstream GitHub owner/repository"));
    };
    let mut result = ForkSync {
        status: "blocked",
        reason: None,
        origin_remote: "origin",
        upstream_remote: "upstream",
        branch_name: None,
        ahead: 0,
        behind: 0,
    };
    let _mutation = super::activity::begin(path)?;
    let remotes = lines(path, &["remote"])?;
    for (remote, reason) in [
        ("origin", "missing-origin"),
        ("upstream", "missing-upstream"),
    ] {
        if !remotes.lines().any(|r| r == remote) {
            return Ok(result.blocked(reason));
        }
        validate_remote(path, remote, false)?;
    }
    validate_remote(path, "origin", true)?;
    let actual = lines(path, &["remote", "get-url", "upstream"])?;
    if !super::hosted::parse(&actual)
        .is_some_and(|(host, slug)| host == "github.com" && slug.eq_ignore_ascii_case(expected))
    {
        return Ok(result.blocked("upstream-mismatch"));
    }
    // Not from the start: another change to the checkout can have been waited for.
    let end = limit.map(|limit| Instant::now() + limit);
    let online = |args: &[&str]| match end {
        Some(end) => {
            let left = end.saturating_duration_since(Instant::now());
            lines_within(path, args, left)
        }
        None if args[0] == "ls-remote" => lines(path, args),
        None => run(path, args).map(|()| String::new()),
    };
    let advertised = online(&["ls-remote", "--symref", "--", "upstream", "HEAD"]);
    if let Err(error) = &advertised
        && let Some(late) = late(error, unchanged("upstream"))
    {
        return Err(late);
    }
    let branch = advertised
        .as_deref()
        .ok()
        .and_then(|s| {
            s.lines().find_map(|line| {
                line.strip_prefix("ref: refs/heads/")?
                    .strip_suffix("\tHEAD")
            })
        })
        .map(str::to_owned)
        .or_else(|| {
            ["main", "master"]
                .into_iter()
                .find(|b| {
                    lines(
                        path,
                        &[
                            "rev-parse",
                            "--verify",
                            &format!("refs/remotes/upstream/{b}^{{commit}}"),
                        ],
                    )
                    .is_ok()
                })
                .map(str::to_owned)
        });
    let Some(branch) = branch else {
        return Ok(result.blocked("missing-upstream-default-branch"));
    };
    git::check_branch(path, &branch)?;
    result.branch_name = Some(branch.clone());
    let remote_ref = |remote: &str| format!("refs/remotes/{remote}/{branch}");
    let fetch = |remote: &str| {
        online(&[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            // A configured refspec could write to a local branch besides.
            "--refmap=",
            "--",
            remote,
            &format!("+refs/heads/{branch}:{}", remote_ref(remote)),
        ])
    };
    for (name, reason) in [
        ("upstream", "missing-upstream-default-branch"),
        ("origin", "missing-origin-branch"),
    ] {
        if let Err(error) = fetch(name) {
            return match late(&error, unchanged(name)) {
                Some(late) => Err(late),
                None => Ok(result.blocked(reason)),
            };
        }
    }
    let tip = |r: &str| {
        lines(
            path,
            &[
                "rev-parse",
                "--verify",
                &format!("{}^{{commit}}", remote_ref(r)),
            ],
        )
    };
    let old = tip("origin")?;
    let new = tip("upstream")?;
    check_oid(&old)?;
    check_oid(&new)?;
    // With its lease the push is a forced one, so commits count as they are and not as they are
    // replaced or grafted here.
    let counts = git::git(path)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_GRAFT_FILE", "/dev/null")
        .args(["rev-list", "--left-right", "--count"])
        .arg(format!("{old}...{new}"))
        .output()?;
    let counts = git::checked(counts)?;
    let mut counts = git::git_line(&counts)?
        .split_whitespace()
        .map(str::parse::<u64>);
    let mut count = || {
        counts
            .next()
            .and_then(Result::ok)
            .ok_or_else(|| invalid("Invalid Git divergence counts"))
    };
    result.ahead = count()?;
    result.behind = count()?;
    if result.ahead > 0 {
        return Ok(result.blocked("diverged"));
    }
    if old == new {
        result.status = "up-to-date";
        return Ok(result);
    }
    let dest = format!("refs/heads/{branch}");
    online(&[
        "push",
        "--no-follow-tags",
        "--recurse-submodules=no",
        &format!("--force-with-lease={dest}:{old}"),
        "--",
        "origin",
        &format!("{new}:{dest}"),
    ])
    .map_err(|error| {
        // A server moves the branch in one step, and can do so after it has all commits.
        let told = format!(
            "The push to origin was under way: {branch} there is as it was or has all new commits of upstream, never a part of them, and nothing is lost. Sync again to see which. If it takes this long each time, run git push origin upstream/{branch}:{branch} in a terminal."
        );
        late(&error, told).unwrap_or(error)
    })?;
    result.status = "synced";
    Ok(result)
}

#[cfg(all(test, unix))]
mod limit_tests {
    use super::*;

    #[test]
    fn a_hidden_git_that_never_answers_is_stopped_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        // An alias stands in for a fetch whose remote never answers.
        let config = "alias.stall=!sleep 300 & echo $! > started; wait";
        let init = git::git(dir.path()).args(["init", "-q"]).status().unwrap();
        assert!(init.success());
        let asked = Instant::now();
        let error =
            run_within(dir.path(), &["-c", config, "stall"], Duration::from_secs(3)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(asked.elapsed() < Duration::from_secs(60));
        let started = std::fs::read_to_string(dir.path().join("started")).unwrap();
        let started: i32 = started.trim().parse().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        // SAFETY: signal 0 only asks whether the process is there.
        while unsafe { libc::kill(started, 0) } == 0 {
            assert!(Instant::now() < deadline, "the child of Git still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_fork_whose_server_never_answers_is_left_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::canonical_path(dir.path()).unwrap();
        let git = |at: &str, args: &[&str]| {
            let author = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
            let mut cmd = git::git(&root.join(at));
            let out = cmd.args(author).args(["-c", "commit.gpgSign=false"]);
            let out = git::checked(out.args(args).output().unwrap()).unwrap();
            String::from_utf8(out).unwrap().trim().to_owned()
        };
        std::fs::create_dir(root.join("upstream")).unwrap();
        git("upstream", &["init", "-q", "-b", "main"]);
        git(
            "upstream",
            &["commit", "-q", "--allow-empty", "-m", "first"],
        );
        git("", &["clone", "-q", "--bare", "upstream", "fork.git"]);
        git("", &["clone", "-q", "fork.git", "repo"]);
        git(
            "upstream",
            &["commit", "-q", "--allow-empty", "-m", "second"],
        );
        let tip = |at: &str| git(at, &["rev-parse", "main"]);
        let (old, new) = (tip("fork.git"), tip("upstream"));
        let address = "git@github.com:upstream/repo.git";
        git("repo", &["remote", "add", "upstream", address]);
        git("repo", &["config", "ssh.variant", "simple"]);
        // SSH is played by a shell that is known, as a new program is looked at for long on macOS.
        let ssh = |script: String| {
            let command = format!("sh -c '{script}' ssh");
            git("repo", &["config", "core.sshCommand", &command]);
        };
        let sync = |seconds| {
            let limit = Some(Duration::from_secs(seconds));
            sync_fork(&root.join("repo"), "upstream/repo", limit)
        };
        let late = |seconds| {
            let error = sync(seconds).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            error.to_string()
        };
        ssh("sleep 300".into());
        let asked = Instant::now();
        let said = late(2);
        assert!(asked.elapsed() < Duration::from_secs(60));
        assert!(
            said.starts_with("It was not done after 2 seconds"),
            "{said}"
        );
        assert!(said.contains("nothing was pushed"), "{said}");

        let upstream = root.join("upstream");
        ssh(format!("exec git-upload-pack \"{}\"", upstream.display()));
        let stall = ["config", "remote.origin.receivepack", "sleep 300; false"];
        git("repo", &stall);
        // A busy machine takes longer to get as far as the push.
        let by_hand = "run git push origin upstream/main:main in";
        let under_way = |said: String| {
            said.contains("The push to origin was under way") && said.contains(by_hand)
        };
        assert!([5, 20, 60].into_iter().any(|limit| under_way(late(limit))));
        assert_eq!((tip("fork.git"), tip("repo")), (old.clone(), old.clone()));

        // Nothing it left behind stands in the way of the next one.
        git("repo", &["config", "--unset", "remote.origin.receivepack"]);
        assert_eq!(sync(60).unwrap().status, "synced");
        assert_eq!(tip("fork.git"), new);
        // The push the text names does the same.
        git("fork.git", &["update-ref", "refs/heads/main", &old]);
        git("repo", &["push", "-q", "origin", "upstream/main:main"]);
        assert_eq!(tip("fork.git"), new);
    }
}

#[cfg(test)]
mod fork_tests {
    use super::*;

    #[test]
    fn a_fork_is_named_by_where_it_takes_pushes_and_without_its_password() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = git::git(dir.path()).args(args).status().unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        git(&["remote", "add", "origin", "https://github.com/me/app"]);
        assert!(fork(dir.path()).unwrap().is_none());
        let upstream = "https://me:secret@github.com/Team/app.git";
        git(&["remote", "add", "upstream", upstream]);
        for (address, named) in [
            ("https://me:secret@github.com/me/app.git", Some("me/app")),
            ("git@gitlab.com:team/app.git", Some("gitlab.com/team/app")),
            (
                "https://me:secret@git.example.invalid/me/app",
                Some("origin"),
            ),
            ("git@github.com:team/app.git", None),
        ] {
            git(&["remote", "set-url", "--push", "origin", address]);
            let found = fork(dir.path()).unwrap();
            assert_eq!(found.as_ref().map(|f| f.origin.as_str()), named);
            assert!(found.is_none_or(|f| f.upstream == "Team/app"));
        }
    }
}

#[cfg(test)]
mod pull_policy_tests {
    use super::*;
    use std::{cell::RefCell, sync::Arc};

    thread_local! {
        /// What happens right after a Git that asks a server ended.
        pub(super) static ENDED: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    }

    #[test]
    fn a_stop_that_comes_as_git_ends_holds_back_what_follows_a_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let done = git::git(dir.path()).args(args).status().unwrap();
            assert!(done.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "t@example.invalid"]);
        git(&["config", "commit.gpgSign", "false"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&["init", "-q", "--bare", "remote.git"]);
        git(&["remote", "add", "origin", "remote.git"]);
        git(&["push", "-q", "-u", "origin", "main"]);
        let transfer = |operation| {
            let online = Arc::new(Online::default());
            let late = online.clone();
            ENDED.set(Some(Box::new(move || late.stop())));
            let done = transfer_online(dir.path(), operation, None, None, Some(&online));
            ENDED.set(None);
            assert!(online.stopped());
            done.map(|_| ()).map_err(|error| error.kind())
        };
        let stopped = Err(io::ErrorKind::Interrupted);
        assert_eq!(transfer(Operation::Fetch), stopped);
        assert_eq!(transfer(Operation::Pull { ff_only: true }), stopped);
        // The server has it all, so this was not stopped.
        let push = Operation::Push {
            force_with_lease: false,
        };
        assert_eq!(transfer(push), Ok(()));
    }

    #[test]
    fn only_a_local_final_git_diagnostic_can_request_pull_policy_guidance() {
        let refusal = "fatal: Not possible to fast-forward, aborting.";
        for output in [
            format!("From local\n{refusal}\r\n"),
            format!("{}\n{refusal}", "x".repeat(100_000)),
            "fatal: Need to specify how to reconcile divergent branches.\n".to_owned(),
        ] {
            assert!(refused_fast_forward(output.as_bytes()).unwrap());
        }
        for output in [
            format!("remote: {refusal}"),
            format!("{}{refusal}", "x".repeat(256)),
            format!("{refusal}\nfatal: authentication failed"),
            "fatal: Cannot fast-forward to multiple branches.".into(),
            "error: Your local changes to the following files would be overwritten by merge".into(),
        ] {
            assert!(!refused_fast_forward(output.as_bytes()).unwrap());
        }
    }
}
