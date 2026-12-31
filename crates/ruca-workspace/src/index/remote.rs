//! Owner-invoked network operations. Only configured remote names reach Git as destinations.
mod failure;
pub mod force;
mod update;

pub use super::online::Online;
pub use failure::{Failure, brief, sentence, why};
pub(crate) use failure::{Said, listen, rest};
pub use update::Bring;

use super::{
    check_oid, checkout,
    online::{Heard, Patience},
    repository,
};
use crate::{git, github::pull_fork, invalid};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read, Seek},
    path::Path,
    process::{Child, Command, ExitStatus},
    sync::mpsc::{self, RecvTimeoutError},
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

pub(crate) fn config(path: &Path, key: &str) -> io::Result<Option<String>> {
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

pub(crate) fn safe_name(name: &str) -> bool {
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

pub(crate) fn safe_transport(url: &str) -> bool {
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

/// What [`Operation::Update`] says where the remote still has the commits that the user's own
/// rebase or amend replaced, so that a pull would bring them back.
pub const PULL_REWRITTEN: &str =
    "The remote still has the commits this branch had before you rewrote it.";

/// [`lines`] for a Git that asks a server.
fn asked(
    path: &Path,
    args: &[&str],
    finish: impl FnOnce(Command, &Heard) -> io::Result<ExitStatus>,
) -> io::Result<String> {
    let mut out = tempfile::tempfile()?;
    failure::explained(path, git::git(path), args, Some(&out), finish)?;
    out.rewind()?;
    let mut text = String::new();
    out.take(1024 * 1024).read_to_string(&mut text)?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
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

/// Runs a Git that asks a server.
fn run_with(path: &Path, args: &[&str], online: Option<&Online>) -> io::Result<()> {
    if let Some(online) = online {
        online.await_shell()?;
    }
    run_by(path, args, |mut cmd, said| match online {
        Some(online) => online.finish(cmd, said),
        None => cmd.status(),
    })
}

/// Runs a Git that works in the checkout alone.
fn run_local(path: &Path, args: &[&str], online: Option<&Online>) -> io::Result<()> {
    run_by(path, args, |mut cmd, said| match online {
        Some(online) => online.local(cmd, std::slice::from_ref(said)),
        None => cmd.status(),
    })
}

fn run_by(
    path: &Path,
    args: &[&str],
    finish: impl FnOnce(Command, &Heard) -> io::Result<ExitStatus>,
) -> io::Result<()> {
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
    cmd.env("GIT_MERGE_AUTOEDIT", "no");
    if args[0] == "rebase" {
        // The messages stay as Git prepares them, as when a rebase is continued.
        cmd.env("GIT_EDITOR", "true");
    }
    failure::explained(path, cmd, args, None, finish)
}

/// Runs `cmd`, a `git` with this command, until it ends. Past `limit` it is stopped with whatever
/// it started.
fn within(mut cmd: Command, command: &str, limit: Duration) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn()?;
    match ended_within(&mut child, limit)? {
        Some(status) => Ok(status),
        None => {
            stop(&mut child, GRACE);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Git {command} took longer than {limit:?}"),
            ))
        }
    }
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

/// How long a child that is stopped has to end, before it is killed and after that.
pub(crate) const GRACE: Duration = Duration::from_secs(2);

/// Stops a child that leads its own process group, and the group with it. One that waits for a disk
/// which does not answer can stay for all that.
pub(crate) fn stop(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    {
        let group = -(child.id() as i32);
        // SAFETY: the child is not reaped yet, so its group id is still its own.
        unsafe { libc::kill(group, libc::SIGTERM) };
        // SAFETY: as above. What is halted hears the first signal once it goes on.
        unsafe { libc::kill(group, libc::SIGCONT) };
        // Asked first, Git removes its lock files.
        if matches!(ended_within(child, grace), Ok(Some(_))) {
            return;
        }
        // SAFETY: as above.
        unsafe { libc::kill(group, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = ended_within(child, grace);
}

/// Halts a child that leads its own process group, and the group with it, or lets them go on.
#[cfg(unix)]
pub(crate) fn halt(child: &Child, halted: bool) {
    let signal = if halted { libc::SIGSTOP } else { libc::SIGCONT };
    // SAFETY: as in [`stop`].
    unsafe { libc::kill(-(child.id() as i32), signal) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Fetch,
    /// What `git pull` does. Nothing can stop it.
    Pull {
        ff_only: bool,
    },
    /// Fetches the branch and then brings it in. Both can be stopped.
    Update(Bring),
    Push {
        force_with_lease: bool,
    },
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
    online: &Online,
) -> io::Result<String> {
    repository(path)?;
    validate_remote(path, remote, false)?;
    git::check_branch(path, branch)?;
    let reference = format!("refs/remotes/{remote}/{branch}");
    let refspec = format!("refs/heads/{branch}:{reference}");
    let patience = Patience {
        silent: SILENT,
        whole: limit,
    };
    fetch_one(profile, path, remote, &refspec, patience, online)?;
    Ok(reference)
}

/// How long a fetch waits for a server that says nothing. It can be asking the user for a sign-in.
const SILENT: Duration = Duration::from_secs(120);

/// How things are after a fetch that was stopped.
fn fetch_stopped() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "The fetch was stopped. Your files and local branches are as they were.",
    )
}

/// Runs `read`, which asks a server and changes nothing, until it ends or `online` is stopped. Then
/// nobody hears its answer.
pub(crate) fn reading<T: Send + 'static>(
    online: &Online,
    read: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || drop(tell.send(read())));
    loop {
        match told.recv_timeout(Duration::from_millis(20)) {
            _ if online.stopped() => return Err(fetch_stopped()),
            Ok(answer) => return answer,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other(
                    "The background task stopped unexpectedly.",
                ));
            }
        }
    }
}

/// With a limit for the whole of it nobody watches the fetch: a question it would ask fails it.
fn fetch_one(
    profile: &Path,
    path: &Path,
    remote: &str,
    refspec: &str,
    patience: Patience,
    online: &Online,
) -> io::Result<()> {
    online.await_shell()?;
    let _mutation = super::activity::begin_in(profile, path)?;
    let args = [
        "fetch",
        // Else a server that is at work cannot be told from one that is gone.
        "--progress",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
        "--refmap=",
        "--",
        remote,
        refspec,
    ];
    let fetch = || {
        let mut cmd = git::git(path);
        if patience.whole.is_some() {
            cmd.env("GCM_INTERACTIVE", "never");
            // Empty turns the password dialogs off. A program the user named can answer on its own.
            for key in ["GIT_ASKPASS", "SSH_ASKPASS"] {
                if std::env::var_os(key).is_none() {
                    cmd.env(key, "");
                }
            }
        }
        let finish = |cmd, said: &Heard| online.fetch(cmd, said, patience);
        failure::explained(path, cmd, &args, None, finish)
    };
    let (_, brought) = refspec.rsplit_once(':').expect("a place for it");
    let there = || lines(path, &["rev-parse", "--verify", "--quiet", brought]).ok();
    let before = there();
    let mut ended = fetch();
    // Git refuses to move what another fetch of the same moved meanwhile. Now it is up to date.
    if let Err(error) = &ended
        && error.kind() != io::ErrorKind::TimedOut
        && !online.stopped()
        && there() != before
    {
        ended = fetch();
    }
    // It can have ended first, but what is to follow it does not begin.
    if online.stopped() {
        return Err(fetch_stopped());
    }
    ended
}

/// Fetch one advertised pull/merge request head and return its exact commit. `online` can stop it,
/// with an error of the kind `Interrupted`.
pub fn review_head(
    profile: &Path,
    path: &Path,
    remote: &str,
    kind: &str,
    number: std::num::NonZeroU32,
    online: &Online,
) -> io::Result<(String, String)> {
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
    let patience = Patience {
        silent: SILENT,
        whole: None,
    };
    fetch_one(profile, path, remote, &refspec, patience, online)?;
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

/// A base's reference and commit, whether that is `local`, `fetched` or `cached`, and why it is
/// `cached`.
pub type Refreshed = (String, String, &'static str, Option<io::Error>);

/// The remote among `names` that `short` begins with, as `origin/main` does, and its branch.
fn remote_of<'a>(names: &'a str, short: &'a str) -> Option<(&'a str, &'a str)> {
    names
        .lines()
        .filter_map(|name| Some((name, short.strip_prefix(name)?.strip_prefix('/')?)))
        .max_by_key(|(name, _)| name.len())
}

/// Whether the user leaves the remote of `base` out of fetches that nobody asked it for, as Git
/// does in `git fetch --all` and in the background.
pub fn left_out(path: &Path, base: Option<&str>) -> bool {
    let base = base.unwrap_or_default();
    let names = lines(path, &["remote"]).unwrap_or_default();
    let tracking = remote_of(&names, base.strip_prefix("refs/remotes/").unwrap_or(base));
    let remote = tracking.map_or("origin", |(name, _)| name);
    ["skipFetchAll", "skipDefaultUpdate"].iter().any(|key| {
        let key = format!("remote.{remote}.{key}");
        lines(path, &["config", "--type=bool", "--get", &key]).is_ok_and(|set| set == "true")
    })
}

/// Refresh only the remote-tracking branch selected as a creation base.
pub(crate) fn refresh_base(
    profile: &Path,
    project: &crate::Project,
    base: &str,
    limit: Option<Duration>,
    online: &Online,
) -> io::Result<Refreshed> {
    use crate::repo_settings::resolve_base;
    let path = &project.path;
    let full = base.strip_prefix("refs/remotes/");
    let short = full.unwrap_or(base);
    let names = lines(path, &["remote"])?;
    let tracking = remote_of(&names, short);
    let local = |reference: &str| -> io::Result<Refreshed> {
        let commit = resolve_base(project, reference)?;
        Ok((reference.to_owned(), commit, "local", None))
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
    let fetched = fetch_base(profile, path, remote, branch, limit, online);
    match (fetched, resolve_base(project, &reference)) {
        (Ok(_), result) => Ok((reference, result?, "fetched", None)),
        // Whoever stopped it wants no older copy either.
        (Err(error), _) if error.kind() == io::ErrorKind::Interrupted => Err(error),
        (Err(error), Ok(cached)) => Ok((reference, cached, "cached", Some(error))),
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
                if is_base {
                    remote = "origin";
                } else if !matches!(remote, "origin" | ".") && tracked.as_deref() == Some(remote) {
                    dest = m;
                }
                // Else it follows a branch of origin, of this repository, or of another remote
                // than it is pushed to, and is published under its own name.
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

/// The setting of a branch with the place that the user agreed to.
pub(crate) const AGREED: &str = "rucaPushTo";

/// Where a push of the checked-out branch goes, for [`transfer`] to be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub branch: String,
    pub remote: String,
    pub target: String,
    /// The repository on GitHub.com that takes the push, as `owner/name`.
    pub repository: Option<String>,
    /// The pull request that Ruca made the remote for, as `owner/name#7`.
    pub pull: Option<String>,
    /// That is not the usual place, so the user [is to be asked](Self::asks) first.
    pub elsewhere: bool,
    /// The user's answer goes for later pushes too.
    pub once: bool,
    /// Stands for the address, which can hold a password, the branch there and the pull request.
    place: String,
}

impl Destination {
    fn agreed(&self) -> String {
        format!("branch.{}.{AGREED}", self.branch)
    }

    /// Whether the user has to agree to the place before the push.
    pub fn asks(&self, path: &Path) -> bool {
        let agreed = || matches!(config(path, &self.agreed()), Ok(Some(to)) if to == self.place);
        self.elsewhere && !(self.once && agreed())
    }

    /// Notes that the user agreed. If that fails, the next push asks again.
    pub fn agree(&self, path: &Path) {
        if self.elsewhere && self.once {
            let key = self.agreed();
            let _ = lines(
                path,
                &["config", "--local", "--replace-all", &key, &self.place],
            );
            if self.pull.is_some() {
                pull_fork::agreed(path, &self.branch, &self.remote, &self.target);
            }
        }
    }
}

/// The usual place is a branch of the same name: in origin, in the remote that the user set for
/// pushes, or where the branch was published before. That is not the project a fork comes from,
/// nor the default branch of another remote than origin, which a branch often only follows, nor
/// where a pull request comes from. The first two are asked about at each push.
pub fn push_destination(path: &Path) -> io::Result<Destination> {
    let (branch, remote, target) = push_target(path)?;
    let chosen = config(path, &format!("branch.{branch}.pushRemote"))?
        .or(config(path, "remote.pushDefault")?)
        .is_some();
    let shared = remote == "upstream" || force::known_default(path, &remote, &target);
    let others = remote != "origin"
        && !chosen
        && lines(path, &["remote"])?.lines().any(|r| r == "origin")
        && shared;
    let address = lines(
        path,
        &["remote", "get-url", "--push", "--all", "--", &remote],
    );
    let address = address.unwrap_or_default();
    let pull = pull_fork::pull_of(path, &remote)?;
    Ok(Destination {
        elsewhere: target != branch || others || pull.is_some(),
        once: pull.is_some() || !shared,
        repository: crate::github::repository_name(&address),
        place: format!(
            "{:x}",
            Sha256::digest(format!("{address}\0{target}\0{pull:?}").as_bytes())
        ),
        pull,
        branch,
        remote,
        target,
    })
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

/// [`transfer`] that `online` can stop while it waits for the server: a fetch, a push, and of an
/// update its fetch and what brings it in. The error is then of the kind `Interrupted` and says
/// how things are.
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
        )
        .map_err(|error| pull_fork::not_fetched(path, remote, error, online))?;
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
            args.extend(refmap.as_deref());
            if ff_only {
                args.push("--ff-only");
            } else if config(path, &format!("branch.{current}.rebase"))?.is_none()
                && config(path, "pull.rebase")?.is_none()
                && config(path, "pull.ff")?.is_none()
            {
                args.push("--no-rebase");
            }
            // By its whole name: a branch can start with a plus, and a tag can be called the same.
            let source = format!("refs/heads/{dest}");
            args.extend(["--", remote, &source]);
            run(path, &args).map_err(|error| pull_fork::not_fetched(path, remote, error, None))?;
        }
        Operation::Update(how) => {
            let refmap = tracking_refspec(path, remote)?.map(|spec| format!("--refmap={spec}"));
            let mut args = vec!["fetch", "--no-recurse-submodules"];
            args.extend(refmap.as_deref());
            // By its whole name, as the remote can have a tag that is called the same.
            let source = format!("refs/heads/{dest}");
            args.extend(["--", remote, &source]);
            run_online(
                &args,
                "The pull was stopped while it was fetching. Your files and local branches are as they were.",
            )
            .map_err(|error| pull_fork::not_fetched(path, remote, error, online))?;
            update::bring_in(path, &current, (remote, dest), how, online)?;
        }
        Operation::Push { force_with_lease } => {
            pull_fork::check(path, remote, dest, online)?;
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
            run_online(&args, &push_stopped(dest, remote))
                .map_err(|error| pull_fork::not_pushed(path, remote, error))?;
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
    let Some(upstream) = crate::github::repository_name(&url) else {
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
    if !crate::github::repository_name(&actual)
        .is_some_and(|name| name.eq_ignore_ascii_case(expected))
    {
        return Ok(result.blocked("upstream-mismatch"));
    }
    // Not from the start: another change to the checkout can have been waited for.
    let end = limit.map(|limit| Instant::now() + limit);
    let finish = |mut cmd: Command, command: &str| match end {
        Some(end) => {
            let left = end.saturating_duration_since(Instant::now());
            within(cmd, command, left)
        }
        None => cmd.status(),
    };
    let online = |args: &[&str]| {
        let finish = |cmd, _: &Heard| finish(cmd, args[0]);
        failure::explained(path, git::git(path), args, None, finish)
    };
    let advertised = asked(
        path,
        &["ls-remote", "--symref", "--", "upstream", "HEAD"],
        |cmd, _| finish(cmd, "ls-remote"),
    );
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
        advertised?;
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
            let absent = why(&error).is_some_and(Failure::no_branch);
            return match late(&error, unchanged(name)) {
                Some(late) => Err(late),
                None if absent => Ok(result.blocked(reason)),
                None => Err(error),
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

    /// A repository with one commit, whose `origin` is at `address`.
    fn repo(address: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::canonical_path(dir.path()).unwrap();
        let path = root.join("repo");
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&path, &["remote", "add", "origin", address]);
        git(&path, &["config", "ssh.variant", "simple"]);
        git(&path, &["update-ref", "refs/remotes/origin/main", "main"]);
        (dir, path)
    }

    fn git(path: &Path, args: &[&str]) -> String {
        let author = ["-c", "user.name=Test", "-c", "user.email=t@example.invalid"];
        let mut cmd = git::git(path);
        let out = cmd.args(author).args(["-c", "commit.gpgSign=false"]);
        let out = git::checked(out.args(args).output().unwrap()).unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    /// A server that takes calls and never answers, and its address for Git.
    fn silent() -> (std::net::TcpListener, String) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("git://{}/app", server.local_addr().unwrap());
        (server, address)
    }

    /// SSH is played by a shell that is known, as a new program is looked at for long on macOS.
    const HANGS: &str =
        "sh -c 'sleep 300 & echo $! > ../child.new; mv ../child.new ../child; wait' ssh";

    fn child(repo: &Path) -> Option<i32> {
        let text = std::fs::read_to_string(repo.with_file_name("child")).ok()?;
        text.trim().parse().ok()
    }

    fn gone(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(30);
        // SAFETY: signal 0 only asks whether the process is there.
        while unsafe { libc::kill(pid, 0) } == 0 {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    fn left_locks(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut found = vec![];
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                found.extend(left_locks(&path));
            } else if path.extension().is_some_and(|end| end == "lock") {
                found.push(path);
            }
        }
        found
    }

    /// Runs `fetch`, stops it once `began` returns, and looks at what is left.
    fn stopped<T: std::fmt::Debug + Send>(
        repo: &Path,
        began: impl FnOnce(),
        fetch: impl FnOnce(&Online) -> io::Result<T> + Send,
    ) {
        let profile = repo.with_file_name("profile");
        let refs = git(repo, &["for-each-ref"]);
        let online = Online::default();
        let (error, took) = std::thread::scope(|scope| {
            let fetch = scope.spawn(|| fetch(&online));
            began();
            let asked = Instant::now();
            online.stop();
            (fetch.join().unwrap().unwrap_err(), asked.elapsed())
        });
        assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{error}");
        assert!(took < Duration::from_secs(20), "{took:?}");
        assert_eq!(git(repo, &["for-each-ref"]), refs);
        assert_eq!(
            left_locks(&repo.join(".git")),
            Vec::<std::path::PathBuf>::new()
        );
        // A child that another test is spawning can share the lock for a moment.
        let deadline = Instant::now() + Duration::from_secs(60);
        while super::super::activity::mutation_in_flight(&profile, repo).unwrap() {
            assert!(Instant::now() < deadline, "the fetch is still on record");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_fetch_that_waits_for_a_server_is_stopped_at_once_and_leaves_nothing() {
        let (server, address) = silent();
        let (_dir, repo) = repo(&address);
        let profile = repo.with_file_name("profile");
        let one = std::num::NonZeroU32::MIN;
        let mut call = None;
        stopped(
            &repo,
            || call = Some(server.accept().unwrap().0),
            |online| review_head(&profile, &repo, "origin", "pr", one, online),
        );
        // Whoever had it open is gone.
        let mut call = call.unwrap();
        let limit = Some(Duration::from_secs(60));
        call.set_read_timeout(limit).unwrap();
        call.read_to_end(&mut vec![]).unwrap();

        // Not from the copy that is there, nor from another base.
        let store = crate::Store::new(profile.clone());
        store.add(&repo).unwrap();
        let mut calls = vec![];
        for (asked, set) in [(Some("origin/main"), None), (None, Some("origin/main"))] {
            store.set_base(&repo, set).unwrap();
            stopped(
                &repo,
                || calls.push(server.accept().unwrap()),
                |online| {
                    let limit = Some(Duration::from_secs(600));
                    store.refresh_worktree_base(&repo, asked, limit, online)
                },
            );
        }
    }

    #[test]
    fn the_fetch_of_a_pull_request_ends_with_all_that_it_started_and_nothing_else() {
        let (_dir, repo) = repo("git@github.com:team/app.git");
        git(&repo, &["config", "core.sshCommand", HANGS]);
        let mut other = Command::new("sleep").arg("300").spawn().unwrap();
        let sha = "a".repeat(40);
        let item = serde_json::json!({
            "number": 7, "id": 9, "head": {"sha": sha},
            "base": {"sha": sha, "repo": {"full_name": "team/app"}},
        });
        let revision = crate::github::pull_details::Revision::from_item("team/app", 7, &item);
        let revision = revision.unwrap();
        stopped(
            &repo,
            || {
                let deadline = Instant::now() + Duration::from_secs(90);
                while child(&repo).is_none() {
                    assert!(Instant::now() < deadline, "Git never asked");
                    std::thread::sleep(Duration::from_millis(10));
                }
            },
            |online| revision.fetch_head(&repo.with_file_name("profile"), &repo, "origin", online),
        );
        assert!(gone(child(&repo).unwrap()), "the child of Git still runs");
        let runs = other.try_wait().unwrap().is_none();
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(runs, "a program of somebody else was ended");
    }

    #[test]
    fn a_fetch_ends_by_itself_when_the_server_falls_silent_and_not_while_it_works() {
        let (_server, address) = silent();
        let (_dir, repo) = repo(&address);
        let profile = repo.with_file_name("profile");
        let spec = "+refs/heads/main:refs/remotes/origin/main";
        let fetch = |silent, whole: Option<u64>| {
            let patience = Patience {
                silent: Duration::from_secs(silent),
                whole: whole.map(Duration::from_secs),
            };
            fetch_one(
                &profile,
                &repo,
                "origin",
                spec,
                patience,
                &Online::default(),
            )
        };
        for (silent, whole, why) in [
            (2, None, "The server said nothing for 2 seconds"),
            (600, Some(2), "The fetch was not done after 2 seconds"),
        ] {
            let asked = Instant::now();
            let error = fetch(silent, whole).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            let said = error.to_string();
            assert!(
                said.starts_with(why) && said.contains("Check the network"),
                "{said}"
            );
            assert!(asked.elapsed() < Duration::from_secs(60));
        }
        // With a limit for all of it, what Git started goes too.
        git(
            &repo,
            &["remote", "set-url", "origin", "git@example.invalid:app"],
        );
        git(&repo, &["config", "core.sshCommand", HANGS]);
        assert!([3, 20, 60].into_iter().any(|whole| {
            let error = fetch(600, Some(whole)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            child(&repo).is_some()
        }));
        assert!(gone(child(&repo).unwrap()), "the child of Git still runs");

        // Slower in all than it may be silent.
        let other = repo.with_file_name("other");
        git(&repo, &["clone", "-q", ".", other.to_str().unwrap()]);
        git(&other, &["commit", "-q", "--allow-empty", "-m", "second"]);
        let works = format!(
            "sh -c 'for i in 1 2 3 4 5 6 7 8 9 10 11 12; do echo at work >&2; sleep 1; done; exec git-upload-pack \"{}\"' ssh",
            other.display()
        );
        git(&repo, &["config", "core.sshCommand", &works]);
        fetch(10, None).unwrap();
        let tip = git(&other, &["rev-parse", "HEAD"]);
        assert_eq!(git(&repo, &["rev-parse", "origin/main"]), tip);
        // How far it was is not among what Git complains of.
        git(
            &repo,
            &[
                "config",
                "core.sshCommand",
                "sh -c 'printf \"Receiving objects:  9%% (1/9)\\rfatal: no luck\\n\" >&2; exit 1' ssh",
            ],
        );
        let said = fetch(600, None).unwrap_err().to_string();
        assert!(said.contains("no luck") && !said.contains("9%"), "{said}");
    }

    #[test]
    fn a_fetch_that_another_of_the_same_was_faster_than_works() {
        let (_dir, repo) = repo("git@example.invalid:app");
        let server = repo.with_file_name("server");
        git(&repo, &["clone", "-q", ".", server.to_str().unwrap()]);
        git(&server, &["update-ref", "refs/pull/1/head", "HEAD"]);
        // As the server packs the objects, the other fetch is done.
        let packs = repo.with_file_name("packs");
        let other = repo.with_file_name("other");
        let script = format!(
            "if [ -f '{0}' ]; then (unset $(env | sed -n 's/^\\(GIT_[A-Z_]*\\)=.*/\\1/p'); GIT_CONFIG_NOSYSTEM=1 git -C '{1}' fetch -q '{2}' \"$(cat '{0}')\") >&2; rm '{0}'; fi\nexec \"$@\"\n",
            other.display(),
            repo.display(),
            server.display(),
        );
        std::fs::write(&packs, script).unwrap();
        let ssh = format!(
            "sh -c 'exec git -c \"uploadpack.packObjectsHook=sh {}\" upload-pack \"{}\"' ssh",
            packs.display(),
            server.display()
        );
        git(&repo, &["config", "core.sshCommand", &ssh]);
        let profile = repo.with_file_name("profile");
        let one = std::num::NonZeroU32::MIN;
        let fetch = || review_head(&profile, &repo, "origin", "pr", one, &Online::default());
        let (reference, _) = fetch().unwrap();
        git(&server, &["commit", "-q", "--allow-empty", "-m", "second"]);
        git(&server, &["update-ref", "refs/pull/1/head", "HEAD"]);
        std::fs::write(&other, format!("+refs/pull/1/head:{reference}")).unwrap();
        let (_, commit) = fetch().unwrap();
        assert!(!other.exists(), "the other fetch did not run");
        assert_eq!(commit, git(&server, &["rev-parse", "HEAD"]));
    }

    #[test]
    fn a_page_that_never_comes_is_not_waited_for_after_a_stop() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", server.local_addr().unwrap());
        let online = Online::default();
        let (error, took) = std::thread::scope(|scope| {
            let reading = scope.spawn(|| {
                reading(&online, move || {
                    let page = crate::api::client()?.get(address).send();
                    page.map(drop).map_err(io::Error::other)
                })
            });
            let _call = server.accept().unwrap();
            let asked = Instant::now();
            online.stop();
            (reading.join().unwrap().unwrap_err(), asked.elapsed())
        });
        assert_eq!(error.kind(), io::ErrorKind::Interrupted, "{error}");
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert_eq!(reading(&Online::default(), || Ok(7)).unwrap(), 7);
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

        // A hook of the repository can stop it, and is heard on both streams.
        git("fork.git", &["update-ref", "refs/heads/main", &old]);
        git("repo", &["config", "core.hooksPath", ".git/hooks"]);
        let hook = root.join("repo/.git/hooks/pre-push");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\necho one; echo two >&2; exit 1\n").unwrap();
        crate::test_program::executable(hook).unwrap();
        let said = sync(90).err().unwrap().to_string();
        let told = "Pre-push hook failed.\n\none\ntwo\nerror: failed to push";
        assert!(said.starts_with(told), "{said}");
        assert_eq!(tip("fork.git"), old);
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
pub(super) mod pull_policy_tests {
    use super::*;
    use std::{cell::RefCell, sync::Arc};

    thread_local! {
        /// What happens right after a Git that asks a server ended.
        pub(in crate::index) static ENDED: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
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
        assert_eq!(transfer(Operation::Update(Bring::Configured)), stopped);
        // The server has it all, so this was not stopped.
        let push = Operation::Push {
            force_with_lease: false,
        };
        assert_eq!(transfer(push), Ok(()));
    }
}
