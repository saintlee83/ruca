//! Orca's Keep local main up to date and its one-click Sync. A workspace made from a remote
//! branch such as `origin/main` moves the local `main` up to it when `main` is only behind;
//! a `main` with commits the remote lacks can be matched to the remote, its commits kept on a
//! new backup branch, and put back. Those are refs only: no checkout, index or file is touched,
//! nothing is deleted, and a branch any worktree has checked out is left to
//! [`fast_forward_checked_out`], whose `git merge --ff-only` moves its files with it.

use std::{
    fs,
    io::{self, ErrorKind, Write as _},
    path::{Path, PathBuf},
    process::{Output, Stdio},
    thread,
    time::Duration,
};

use crate::{Project, Store, git};

/// What a new workspace's check found to tell: the local branch, the remote branch it was
/// compared with (`origin/main`), and why the local branch was not updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub branch: String,
    pub remote: String,
    pub status: Status,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// `commits` only the local branch has, counted in a repository Git calls complete:
    /// what [`sync`] acts on.
    LocalOnly {
        commits: u64,
        request: Request,
    },
    /// Only behind, by `commits`, in at most one checkout: Orca's suggestion to turn Keep local
    /// main up to date on, while it is off.
    Behind {
        commits: u64,
    },
    /// A shallow clone hides the shared history, so Git cannot prove local is only behind.
    Shallow,
    /// Not a fast-forward, with no count.
    NotFastForward,
    Error,
}

/// The branch Sync and Undo act on and the two tips the card counted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub branch: String,
    pub local_oid: String,
    pub remote_oid: String,
}

/// How Sync, Undo or a second look ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Sync: the branch matches the remote and `backup` has its commits. Undo: the branch is
    /// back on them, and `backup` keeps them too. `checked_out_after`, for either, when a
    /// checkout claimed the branch in the instant before the write; its files were not touched.
    Done {
        backup: String,
        checked_out_after: bool,
    },
    Failed(Failure),
    /// Git's answer was lost and the refs match neither side: `backup` may have the commits.
    Uncertain {
        backup: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub reason: Reason,
    /// Git's own words, shown behind the card's chevron.
    pub output: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The branch moved since it was counted.
    Changed,
    /// A checkout, rebase or bisect has the branch.
    CheckedOut,
    /// Ruca could not tell whether a checkout has the branch, so it wrote nothing.
    Unverifiable,
    /// The repository or refs no longer qualify: shallow, a symbolic branch, nothing
    /// local-only, or bad ids.
    NotEligible,
    Error,
}

impl From<Reason> for Failure {
    fn from(reason: Reason) -> Self {
        Self {
            reason,
            output: None,
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::error(&error.to_string())
    }
}

impl Failure {
    fn error(output: &str) -> Self {
        let output = output.trim();
        Self {
            reason: Reason::Error,
            output: (!output.is_empty()).then(|| output.chars().take(2000).collect()),
        }
    }
}

// Why: update-ref runs the reference-transaction hook; these writes never run repository code.
pub(crate) const NO_HOOKS: [&str; 4] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
];
/// What Git keeps in a worktree's own folder while an operation there is unfinished.
const UNFINISHED: [&str; 7] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];
const MAX_NAME_RACES: usize = 3;
const MAX_BACKUP_SUFFIX: u32 = 100;
/// Orca's waits before trying again while another Git holds a lock.
const LOCK_RETRIES_MS: [u64; 3] = [50, 150, 400];

impl Store {
    /// Orca's Keep local main up to date, after the workspace with the new branch `created` was
    /// made from `base`, or else the project's base: none when there is nothing to tell. It
    /// never fails the workspace; a Git failure is told as one.
    pub fn refresh_local_base(
        &self,
        project: &Project,
        base: Option<&str>,
        created: &str,
    ) -> Option<Report> {
        let saved = self.repo_settings(&project.path).ok()?;
        refresh(
            &project.path,
            base.or(saved.base_ref.as_deref()).unwrap_or("HEAD"),
            created,
        )
    }

    /// [`fast_forward_checked_out`] for the same base, for a thread nothing waits on.
    pub fn fast_forward_checked_out_base(
        &self,
        project: &Project,
        base: Option<&str>,
        created: &str,
    ) {
        if let Ok(saved) = self.repo_settings(&project.path) {
            fast_forward_checked_out(
                self.profile_dir(),
                &project.path,
                base.or(saved.base_ref.as_deref()).unwrap_or("HEAD"),
                created,
            );
        }
    }

    /// Orca's suggestion while Keep local main up to date is off: [`behind`] for the base a
    /// new workspace was made from, or else the project's base. It only reads.
    pub fn local_base_behind(&self, project: &Project, base: Option<&str>) -> Option<Report> {
        let saved = self.repo_settings(&project.path).ok()?;
        behind(
            &project.path,
            base.or(saved.base_ref.as_deref()).unwrap_or("HEAD"),
        )
    }
}

/// How many commits the local branch named like the remote branch `base` names is behind
/// it, when it is only behind and no more than one worktree has it. Moves nothing.
pub fn behind(repo: &Path, base: &str) -> Option<Report> {
    let (branch, remote) = tracking(repo, base)?;
    let Inspection::Behind { commits, .. } =
        inspect(repo, &branch, &format!("refs/remotes/{remote}"))
    else {
        return None;
    };
    Some(Report {
        branch,
        remote,
        status: Status::Behind { commits },
    })
}

/// Moves the local branch named like the remote branch `base` names up to it when it is only
/// behind, and says why when it cannot.
pub fn refresh(repo: &Path, base: &str, created: &str) -> Option<Report> {
    let (branch, remote) = tracking(repo, base)?;
    // `worktree add -b` made that branch itself; refreshing it would race its own ref write.
    if branch == created {
        return None;
    }
    let status = fast_forward(repo, &branch, &format!("refs/remotes/{remote}"))?;
    Some(Report {
        branch,
        remote,
        status,
    })
}

/// The local branch a remote-tracking `base` stands for, and the remote branch's short name:
/// `origin/main` gives `main`, the remote matched as the longest configured one.
fn tracking(repo: &Path, base: &str) -> Option<(String, String)> {
    let out = git::git(repo)
        .args([
            "rev-parse",
            "--verify",
            "--symbolic-full-name",
            "--end-of-options",
            base,
        ])
        .output()
        .ok()?;
    let full = git::checked(out).ok()?;
    let short = git::git_line(&full).ok()?.strip_prefix("refs/remotes/")?;
    let remotes = git::checked(git::git(repo).arg("remote").output().ok()?).ok()?;
    let remote = std::str::from_utf8(&remotes)
        .ok()?
        .lines()
        .filter(|remote| {
            short.len() > remote.len() + 1
                && short.starts_with(remote)
                && short.as_bytes()[remote.len()] == b'/'
        })
        .max_by_key(|remote| remote.len())?;
    let branch = &short[remote.len() + 1..];
    (branch != "HEAD").then(|| (branch.to_owned(), short.to_owned()))
}

enum Inspection {
    Nothing,
    Behind {
        local: String,
        remote: String,
        commits: u64,
        /// The one worktree that has the branch checked out: only there may it move.
        owner: Option<PathBuf>,
    },
    Tell(Status),
}

/// Orca's read-only inspection of the branch. One checked out is told of only while it is
/// strictly behind.
fn inspect(repo: &Path, branch: &str, remote_ref: &str) -> Inspection {
    let local_ref = &format!("refs/heads/{branch}");
    let (Ok(local), Ok(remote)) = (commit(repo, local_ref), commit(repo, remote_ref)) else {
        // Only a branch proven absent is silent: a failed read proves nothing.
        return if absent(repo, local_ref) {
            Inspection::Nothing
        } else {
            Inspection::Tell(Status::NotFastForward)
        };
    };
    if local == remote {
        return Inspection::Nothing;
    }
    // A branch alias moves the branch it names, whose checkouts this does not look for.
    match symbolic(repo, local_ref) {
        Some(false) => {}
        Some(true) => return Inspection::Nothing,
        None => return Inspection::Tell(Status::Error),
    }
    let owner = match usage(repo, local_ref) {
        Ok(Use::Free) => None,
        Ok(Use::CheckedOut(Some(owner))) => Some(owner),
        // A rebase or bisect, or several checkouts, own it.
        Ok(_) => return Inspection::Nothing,
        Err(_) => return Inspection::Tell(Status::Error),
    };
    let range = format!("{local}...{remote}");
    let counts = match git::git(repo)
        .args(["rev-list", "--left-right", "--count", &range])
        .output()
        .and_then(git::checked)
    {
        Ok(out) => {
            let text = String::from_utf8_lossy(&out).into_owned();
            let mut numbers = text.split_whitespace().map(str::parse::<u64>);
            match (numbers.next(), numbers.next()) {
                (Some(Ok(ahead)), Some(Ok(behind))) => Some((ahead, behind)),
                _ => None,
            }
        }
        Err(_) if owner.is_some() => return Inspection::Nothing,
        Err(_) => return Inspection::Tell(Status::NotFastForward),
    };
    if let Some((0, behind)) = counts
        && behind > 0
    {
        return Inspection::Behind {
            local,
            remote,
            commits: behind,
            owner,
        };
    }
    if owner.is_some() {
        return Inspection::Nothing;
    }
    let shallow = shallow(repo);
    if shallow == Some(true) && merge_base_missing(repo, &local, &remote) {
        return Inspection::Tell(Status::Shallow);
    }
    // Only a repository Git calls complete gets a count: past a shallow boundary, old commits
    // look local-only.
    match counts {
        Some((ahead, _)) if ahead > 0 && shallow == Some(false) => {
            Inspection::Tell(Status::LocalOnly {
                commits: ahead,
                request: Request {
                    branch: branch.to_owned(),
                    local_oid: local,
                    remote_oid: remote,
                },
            })
        }
        _ => Inspection::Tell(Status::NotFastForward),
    }
}

/// Orca's fast-forward: a compare-and-swap of a branch no worktree has checked out, never
/// touching a working tree or index. None when it moved or had nothing to do.
fn fast_forward(repo: &Path, branch: &str, remote_ref: &str) -> Option<Status> {
    let (local, remote) = match inspect(repo, branch, remote_ref) {
        Inspection::Nothing => return None,
        Inspection::Tell(status) => return Some(status),
        // Left to fast_forward_checked_out.
        Inspection::Behind { owner: Some(_), .. } => return None,
        Inspection::Behind { local, remote, .. } => (local, remote),
    };
    let full = format!("refs/heads/{branch}");
    let message = format!("ruca: fast-forward to {remote_ref}");
    let args = [
        "update-ref",
        "--no-deref",
        "-m",
        &message,
        &full,
        &remote,
        &local,
    ];
    match write_unless_in_use(repo, &full, &args, None) {
        Write::Done | Write::InUse => None,
        // A pull since may already have moved it; a commit leaves it diverged.
        Write::Failed(_) | Write::Lost => match ancestor(repo, &remote, &full) {
            Ok(true) => None,
            Ok(false) if matches!(ancestor(repo, &full, &remote), Ok(false)) => {
                Some(Status::NotFastForward)
            }
            _ => Some(Status::Error),
        },
    }
}

/// Orca's update of a base some worktree has checked out, once the workspace is made: a
/// `merge --ff-only` in that worktree when it has no tracked changes and nothing unfinished.
/// Silent: a skipped one is tried again by the next workspace. It has no time limit, as
/// stopping a merge halfway leaves half of the files updated, so nothing may wait on it.
pub fn fast_forward_checked_out(profile: &Path, repo: &Path, base: &str, created: &str) {
    if let Some((branch, remote)) = tracking(repo, base)
        && branch != created
        && let Inspection::Behind {
            local,
            remote,
            owner: Some(owner),
            ..
        } = inspect(repo, &branch, &format!("refs/remotes/{remote}"))
        && let Ok(_mutation) = crate::index::activity::begin_in(profile, &owner)
    {
        let _ = merge_in(repo, &owner, &branch, &local, &remote);
    }
}

/// Fast-forwards `branch` from `local` to `remote` in `owner`, the worktree that has it. False
/// when something there forbids it, checked again right before the merge.
fn merge_in(
    repo: &Path,
    owner: &Path,
    branch: &str,
    local: &str,
    remote: &str,
) -> io::Result<bool> {
    // `-c branch.<name>.mergeOptions=` ends at the first `=`, so it cannot be reset for such a name.
    if branch.contains('=') {
        return Ok(false);
    }
    let read = |path: &Path, args: &[&str]| -> io::Result<String> {
        let out = git::checked(git::git(path).args(args).output()?)?;
        Ok(git::git_line(&out)?.to_owned())
    };
    // Another repository can stand where a worktree was removed by hand.
    let common = |path: &Path| -> io::Result<PathBuf> {
        fs::canonicalize(path.join(read(path, &["rev-parse", "--git-common-dir"])?))
    };
    if common(owner)? != common(repo)? {
        return Ok(false);
    }
    let dir = owner.join(read(owner, &["rev-parse", "--git-dir"])?);
    for name in UNFINISHED {
        if dir.join(name).try_exists()? {
            return Ok(false);
        }
    }
    // Read without index.lock, so that it cannot fail a Git the user runs there meanwhile.
    let status = [
        "--no-optional-locks",
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain",
        "--untracked-files=no",
    ];
    if !read(owner, &status)?.is_empty() {
        return Ok(false);
    }
    let full = format!("refs/heads/{branch}");
    if !matches!(usage(repo, &full)?, Use::CheckedOut(Some(now)) if now == owner)
        || read(owner, &["symbolic-ref", "-q", "HEAD"])? != full
        || commit(owner, "HEAD")? != local
    {
        return Ok(false);
    }
    // Orca's arguments: settings that would stash, squash, make a merge commit or start a
    // cleanup are off, and files Git ignores are not overwritten. Git refuses the rest itself.
    let out = git::git(owner)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(NO_HOOKS)
        .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
        .args(["-c", "merge.autoStash=false", "-c"])
        .arg(format!("branch.{branch}.mergeOptions="))
        .args(["merge", "--ff-only", "-s", "recursive"])
        .args(["--no-overwrite-ignore", "--no-stat", "-q", remote])
        .output()?;
    Ok(out.status.success())
}

/// Orca's Sync: saves the local tip on a new `<branch>-backup` branch and moves the branch to
/// the remote tip in one Git transaction, so the backup exists exactly when the branch moved.
/// The compare-and-swap leaves a branch that moved since it was counted alone.
pub fn sync(repo: &Path, request: &Request) -> Outcome {
    let full = format!("refs/heads/{}", request.branch);
    let counted = &request.local_oid;
    if let Err(failure) = eligible(repo, request).and_then(|()| free_at(repo, &full, counted)) {
        return Outcome::Failed(failure);
    }
    for _ in 0..MAX_NAME_RACES {
        let backup = match backup_name(repo, &request.branch) {
            Ok(backup) => backup,
            Err(e) => return Outcome::Failed(e.into()),
        };
        let backup_ref = format!("refs/heads/{backup}");
        match move_with_backup(repo, request, &backup) {
            Write::Done => return written(repo, &full, backup),
            Write::InUse => return Outcome::Failed(refused_in_use(repo, &full)),
            Write::Lost => return Outcome::Uncertain { backup },
            Write::Failed(output) => match settled(repo, request, &backup_ref) {
                Settled::Committed => return written(repo, &full, backup),
                Settled::Unknown => return Outcome::Uncertain { backup },
                Settled::Moved => return Outcome::Failed(Reason::Changed.into()),
                // Another writer took the name between the read and the write: pick again.
                Settled::NotCommitted if exists(repo, &backup_ref) => continue,
                Settled::NotCommitted => return Outcome::Failed(Failure::error(&output)),
            },
        }
    }
    Outcome::Failed(Reason::Error.into())
}

/// Sync's one Git transaction: `create` refuses a backup name taken since it was picked, and
/// the compare-and-swap a branch moved since it was counted, each refusing the whole of it.
fn move_with_backup(repo: &Path, request: &Request, backup: &str) -> Write {
    let full = format!("refs/heads/{}", request.branch);
    let (local, remote) = (&request.local_oid, &request.remote_oid);
    let message = format!(
        "ruca: sync {} to remote, local commits on {backup}",
        request.branch
    );
    let stdin = format!("create refs/heads/{backup} {local}\nupdate {full} {remote} {local}\n");
    let args = ["update-ref", "--no-deref", "-m", &message, "--stdin"];
    write_unless_in_use(repo, &full, &args, Some(&stdin))
}

/// Orca's Undo: puts the branch back on the tip Sync saved, with a compare-and-swap from the
/// remote tip, so a branch that moved since is left alone. The backup branch is kept.
pub fn undo(repo: &Path, request: &Request, backup: &str) -> Outcome {
    let full = format!("refs/heads/{}", request.branch);
    let (local, remote) = (&request.local_oid, &request.remote_oid);
    if let Err(failure) = ids_and_ref(repo, request).and_then(|()| free_at(repo, &full, remote)) {
        return Outcome::Failed(failure);
    }
    let message = format!(
        "ruca: undo sync of {}, local commits stay on {backup}",
        request.branch
    );
    // Asked only once the write is known to have landed: as Sync, Undo says so when a checkout
    // claimed the branch in the instant before it, whose files then stay on the remote's.
    let done = || written(repo, &full, backup.to_owned());
    let uncertain = Outcome::Uncertain {
        backup: backup.to_owned(),
    };
    let args = [
        "update-ref",
        "--no-deref",
        "-m",
        &message,
        &full,
        local,
        remote,
    ];
    match write_unless_in_use(repo, &full, &args, None) {
        Write::Done => done(),
        Write::InUse => Outcome::Failed(refused_in_use(repo, &full)),
        Write::Lost => uncertain,
        Write::Failed(output) => match tip(repo, &full) {
            Some(tip) if tip == *local => done(),
            Some(tip) if tip == *remote => Outcome::Failed(Failure::error(&output)),
            Some(_) => Outcome::Failed(Reason::Changed.into()),
            None => uncertain,
        },
    }
}

/// A second look at a Sync left uncertain: a write that committed reads as synced; anything
/// else stays uncertain.
pub fn reconcile(repo: &Path, request: &Request, backup: &str) -> Outcome {
    let full = format!("refs/heads/{}", request.branch);
    match settled(repo, request, &format!("refs/heads/{backup}")) {
        Settled::Committed => written(repo, &full, backup.to_owned()),
        _ => Outcome::Uncertain {
            backup: backup.to_owned(),
        },
    }
}

/// Full, nonzero ids of one kind, the remote tip a commit, a complete repository and commits
/// only the local tip has.
fn eligible(repo: &Path, request: &Request) -> Result<(), Failure> {
    ids_and_ref(repo, request)?;
    let (local, remote) = (&request.local_oid, &request.remote_oid);
    if commit(repo, remote)? != *remote || shallow(repo) != Some(false) {
        return Err(Reason::NotEligible.into());
    }
    let range = format!("{remote}..{local}");
    let out = git::checked(
        git::git(repo)
            .args(["rev-list", "--count", &range])
            .output()?,
    )?;
    match git::git_line(&out)?.parse::<u64>() {
        Ok(count) if count > 0 => Ok(()),
        _ => Err(Reason::NotEligible.into()),
    }
}

/// Full, nonzero ids and a branch that is a valid, direct ref: a symbolic one would move the
/// ref it names.
fn ids_and_ref(repo: &Path, request: &Request) -> Result<(), Failure> {
    let valid = |oid: &str| {
        matches!(oid.len(), 40 | 64)
            && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && oid.bytes().any(|b| b != b'0')
    };
    let (local, remote) = (&request.local_oid, &request.remote_oid);
    if !valid(local) || !valid(remote) || local.len() != remote.len() {
        return Err(Reason::NotEligible.into());
    }
    let full = format!("refs/heads/{}", request.branch);
    git::checked(git::git(repo).args(["check-ref-format", &full]).output()?)?;
    match symbolic(repo, &full) {
        Some(false) => Ok(()),
        Some(true) => Err(Reason::NotEligible.into()),
        None => Err(Failure::error(&format!("Could not read {full}"))),
    }
}

/// A failure when the branch is no longer at `expected`, or a checkout, rebase or bisect has it.
fn free_at(repo: &Path, full_ref: &str, expected: &str) -> Result<(), Failure> {
    let tip = tip(repo, full_ref);
    // A read that failed is not proof the branch moved: that is a Git error, which can be retried.
    if tip.is_none() && !absent(repo, full_ref) {
        return Err(Failure::error(&format!("Could not read {full_ref}")));
    }
    if tip.as_deref() != Some(expected) {
        return Err(Reason::Changed.into());
    }
    if in_use(repo, full_ref)? {
        return Err(Reason::CheckedOut.into());
    }
    Ok(())
}

/// The first `<branch>-backup[-N]` no branch takes, compared without case since macOS and
/// Windows fold ref file names, and never a folder of branches.
fn backup_name(repo: &Path, branch: &str) -> io::Result<String> {
    let out = git::checked(
        git::git(repo)
            .args([
                "for-each-ref",
                "--format=%(refname:lstrip=2)",
                "refs/heads/",
            ])
            .output()?,
    )?;
    let taken: Vec<String> = String::from_utf8_lossy(&out)
        .lines()
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    for name in backup_candidates(branch) {
        let folded = name.to_lowercase();
        let folder = format!("{folded}/");
        if !taken.iter().any(|t| *t == folded || t.starts_with(&folder)) {
            return Ok(name);
        }
    }
    Err(io::Error::other(format!(
        "No free backup branch name for {branch}"
    )))
}

/// Both owner and paired operations choose a backup from this bounded sequence.
/// The caller must reserve its candidate in the same transaction as the move.
pub fn backup_candidates(branch: &str) -> impl Iterator<Item = String> + '_ {
    (1..=MAX_BACKUP_SUFFIX).map(move |attempt| {
        if attempt == 1 {
            format!("{branch}-backup")
        } else {
            format!("{branch}-backup-{attempt}")
        }
    })
}

/// The write landed, saying so when a checkout claimed the branch in the instant before it:
/// Git has no lock against one, and that checkout's files are left where they were.
fn written(repo: &Path, full_ref: &str, backup: String) -> Outcome {
    Outcome::Done {
        backup,
        checked_out_after: matches!(in_use(repo, full_ref), Ok(true)),
    }
}

/// Why a write was refused at its last check: a known owner, or an answer Ruca could not get.
fn refused_in_use(repo: &Path, full_ref: &str) -> Failure {
    match in_use(repo, full_ref) {
        Ok(true) => Reason::CheckedOut.into(),
        _ => Reason::Unverifiable.into(),
    }
}

enum Settled {
    Committed,
    NotCommitted,
    Moved,
    Unknown,
}

/// Which side of the transaction the refs are on after Git did not say it committed.
fn settled(repo: &Path, request: &Request, backup_ref: &str) -> Settled {
    let tip = tip(repo, &format!("refs/heads/{}", request.branch));
    let backup = self::tip(repo, backup_ref);
    if tip.as_deref() == Some(&request.remote_oid) && backup.as_deref() == Some(&request.local_oid)
    {
        Settled::Committed
    } else if tip.as_deref() == Some(&request.local_oid) {
        Settled::NotCommitted
    } else if tip.is_none() {
        Settled::Unknown
    } else {
        Settled::Moved
    }
}

pub(crate) enum Write {
    Done,
    /// The branch is in use, or Ruca could not tell: Git never ran.
    InUse,
    /// Git ran and did not succeed, or never started, with what it said.
    Failed(String),
    /// Git started and its end was not seen: it may still write.
    Lost,
}

/// Orca's update-ref unless the branch is in use: checked again right before Git starts, as a
/// checkout made since the last check would be stranded, with repository hooks off; tried
/// again while another Git holds a lock.
pub(crate) fn write_unless_in_use(
    repo: &Path,
    full_ref: &str,
    args: &[&str],
    stdin: Option<&str>,
) -> Write {
    for wait in LOCK_RETRIES_MS.iter().map(Some).chain([None]) {
        // An unanswered check counts as in use.
        if !matches!(in_use(repo, full_ref), Ok(false)) {
            return Write::InUse;
        }
        #[cfg(test)]
        tests::BEFORE_WRITE.with_borrow(|race| race.iter().for_each(|race| race()));
        let mut command = git::git(repo);
        command
            .args(NO_HOOKS)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => return Write::Failed(e.to_string()),
        };
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            // A Git that stopped reading says why on stderr.
            let _ = pipe.write_all(text.as_bytes());
        }
        let Ok(out) = child.wait_with_output() else {
            return Write::Lost;
        };
        if out.status.success() {
            return Write::Done;
        }
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        // Only another Git holding a lock passes; a compare-and-swap mismatch does not.
        let locked = said.contains("Unable to create '") && said.contains(".lock': File exists");
        match wait {
            Some(ms) if locked => thread::sleep(Duration::from_millis(*ms)),
            _ => return Write::Failed(said),
        }
    }
    unreachable!("the last try returns")
}

pub(crate) enum Use {
    Free,
    /// A rebase or bisect holds it.
    Reserved,
    /// The worktree, when just one has the branch, and under its own name.
    CheckedOut(Option<PathBuf>),
}

pub(crate) fn in_use(repo: &Path, full_ref: &str) -> io::Result<bool> {
    Ok(!matches!(usage(repo, full_ref)?, Use::Free))
}

/// Git's rule for a branch in use: checked out in any worktree, prunable ones too and through a
/// branch alias, or reserved by a rebase or bisect. Compared without case, as a case-insensitive
/// file system checks `Main` out as `main`.
pub(crate) fn usage(repo: &Path, full_ref: &str) -> io::Result<Use> {
    let same = |name: &str| {
        let name = name.trim();
        name.eq_ignore_ascii_case(full_ref)
            || format!("refs/heads/{name}").eq_ignore_ascii_case(full_ref)
    };
    // Git resolves each worktree's HEAD for the listing, whatever holds its refs.
    let listed = git::checked(
        git::git(repo)
            .args(["worktree", "list", "--porcelain"])
            .output()?,
    )?;
    let listed = String::from_utf8_lossy(&listed);
    let (mut path, mut owners) = (None, Vec::new());
    for line in listed.lines() {
        if let Some(worktree) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(worktree));
        } else if let Some(name) = line.strip_prefix("branch ").map(str::trim)
            && name.eq_ignore_ascii_case(full_ref)
        {
            owners.push(path.take().filter(|_| name == full_ref));
        }
    }
    // A rebase or bisect reserves its branch while the worktree shows a detached HEAD.
    let common = git::checked(
        git::git(repo)
            .args(["rev-parse", "--git-common-dir"])
            .output()?,
    )?;
    let common = repo.join(git::git_line(&common)?);
    let mut dirs = vec![common.clone()];
    match fs::read_dir(common.join("worktrees")) {
        Ok(entries) => {
            for entry in entries {
                let dir = entry?.path();
                if dir.is_dir() {
                    dirs.push(dir);
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    for dir in dirs {
        for file in [
            "rebase-merge/head-name",
            "rebase-apply/head-name",
            "rebase-merge/update-refs",
            "BISECT_START",
        ] {
            match fs::read_to_string(dir.join(file)) {
                Ok(text) if text.lines().any(same) => return Ok(Use::Reserved),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(match owners.pop() {
        None => Use::Free,
        Some(owner) => Use::CheckedOut(owner.filter(|_| owners.is_empty())),
    })
}

/// The full id of the commit `name` names.
fn commit(repo: &Path, name: &str) -> io::Result<String> {
    let out = git::checked(
        git::git(repo)
            .args(["rev-parse", "--verify", "--end-of-options"])
            .arg(format!("{name}^{{commit}}"))
            .output()?,
    )?;
    let id = git::git_line(&out)?;
    if id.is_empty() {
        return Err(io::Error::other(format!(
            "{name} did not resolve to a commit"
        )));
    }
    Ok(id.to_owned())
}

/// The branch's commit, or none when Git cannot read it.
fn tip(repo: &Path, full_ref: &str) -> Option<String> {
    commit(repo, full_ref).ok()
}

/// Git's exit 1 with nothing said: no such ref, or no common ancestor.
fn silent_no(out: &Output) -> bool {
    out.status.code() == Some(1) && out.stderr.trim_ascii().is_empty()
}

/// Only Git's silent exit 1 proves a ref absent; a probe that failed proves nothing.
pub(crate) fn absent(repo: &Path, full_ref: &str) -> bool {
    git::git(repo)
        .args(["show-ref", "--verify", "--quiet", "--", full_ref])
        .output()
        .is_ok_and(|out| silent_no(&out))
}

fn exists(repo: &Path, full_ref: &str) -> bool {
    git::git(repo)
        .args(["show-ref", "--verify", "--quiet", "--", full_ref])
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Whether `full_ref` is a symbolic ref; none when Git could not say.
pub(crate) fn symbolic(repo: &Path, full_ref: &str) -> Option<bool> {
    let out = git::git(repo)
        .args(["symbolic-ref", "-q", full_ref])
        .output()
        .ok()?;
    if out.status.success() {
        Some(true)
    } else {
        silent_no(&out).then_some(false)
    }
}

/// Git's answer to whether the repository is shallow, or none when it gave none.
fn shallow(repo: &Path) -> Option<bool> {
    let out = git::git(repo)
        .args(["rev-parse", "--is-shallow-repository"])
        .output()
        .ok()?;
    match git::git_line(&git::checked(out).ok()?).ok()? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// In a shallow repository a boundary makes older commits look local-only; a missing merge
/// base tells that apart from divergence.
fn merge_base_missing(repo: &Path, local: &str, remote: &str) -> bool {
    git::git(repo)
        .args(["merge-base", local, remote])
        .output()
        .is_ok_and(|out| silent_no(&out))
}

pub(crate) fn ancestor(repo: &Path, ancestor: &str, descendant: &str) -> io::Result<bool> {
    let out = git::git(repo)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .output()?;
    if out.status.success() {
        Ok(true)
    } else if silent_no(&out) {
        Ok(false)
    } else {
        git::checked(out).map(|_| false)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// What a test has happen between a write's last in-use check and the write, where a
        /// checkout by someone else can slip in.
        pub(crate) static BEFORE_WRITE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    }

    /// Runs Git in `repo` with an identity for commits and returns what it printed.
    fn run(repo: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    #[test]
    fn the_sync_transaction_writes_nothing_unless_all_of_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        run(repo, &["init", "-q", "-b", "main"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "remote"]);
        let remote = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "counted"]);
        let counted = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "newer"]);
        let newer = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["switch", "-q", "--detach"]);
        let request = |local: &str| Request {
            branch: "main".into(),
            local_oid: local.into(),
            remote_oid: remote.clone(),
        };
        let tips = || {
            (
                tip(repo, "refs/heads/main"),
                tip(repo, "refs/heads/main-backup"),
            )
        };

        // The branch moved after it was counted: the compare-and-swap refuses, and the
        // backup is not made either.
        let Write::Failed(said) = move_with_backup(repo, &request(&counted), "main-backup") else {
            panic!("a moved branch was written");
        };
        assert!(said.contains("but expected"), "{said}");
        assert_eq!(tips(), (Some(newer.clone()), None));
        assert!(matches!(
            settled(repo, &request(&counted), "refs/heads/main-backup"),
            Settled::Moved
        ));
        // A backup name taken since it was picked refuses the move too.
        run(repo, &["branch", "taken", &remote]);
        assert!(matches!(
            move_with_backup(repo, &request(&newer), "taken"),
            Write::Failed(_)
        ));
        assert_eq!(tips(), (Some(newer.clone()), None));
        // A checkout of the branch keeps Git from running at all.
        run(repo, &["switch", "-q", "main"]);
        assert!(matches!(
            move_with_backup(repo, &request(&newer), "main-backup"),
            Write::InUse
        ));
        assert!(matches!(
            written(repo, "refs/heads/main", "main-backup".into()),
            Outcome::Done {
                checked_out_after: true,
                ..
            }
        ));
        run(repo, &["switch", "-q", "--detach"]);
        assert!(matches!(
            move_with_backup(repo, &request(&newer), "main-backup"),
            Write::Done
        ));
        assert_eq!(tips(), (Some(remote.clone()), Some(newer)));
    }

    #[test]
    fn a_checkout_that_changed_since_it_was_looked_at_is_not_merged_into() {
        let dir = tempfile::tempdir().unwrap();
        run(dir.path(), &["init", "-q", "-b", "main", "repo"]);
        // As Git spells it in its listing.
        let at = |path: &Path| PathBuf::from(run(path, &["rev-parse", "--show-toplevel"]));
        let repo = &at(&dir.path().join("repo"));
        run(repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let local = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["switch", "-q", "-c", "ahead"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "two"]);
        let middle = run(repo, &["rev-parse", "HEAD"]);
        run(repo, &["commit", "-q", "--allow-empty", "-m", "three"]);
        let remote = run(repo, &["rev-parse", "HEAD"]);
        let merge = || merge_in(repo, repo, "main", &local, &remote).unwrap();

        // Another branch is checked out there now, one that could be fast-forwarded too.
        run(repo, &["switch", "-q", "-c", "other", &local]);
        assert!(!merge());
        assert_eq!(tip(repo, "refs/heads/other"), Some(local.clone()));
        assert_eq!(tip(repo, "refs/heads/main"), Some(local.clone()));
        // The branch moved, though it is still only behind.
        run(repo, &["switch", "-q", "main"]);
        run(repo, &["merge", "-q", "--ff-only", &middle]);
        assert!(!merge());
        assert_eq!(tip(repo, "refs/heads/main"), Some(middle));
        run(repo, &["reset", "-q", "--hard", &local]);
        assert!(merge());
        assert_eq!(tip(repo, "refs/heads/main"), Some(remote.clone()));

        // A clone stands where the worktree was removed by hand: Git still lists the path.
        run(repo, &["reset", "-q", "--hard", &local]);
        run(repo, &["switch", "-q", "--detach"]);
        let linked = repo.with_file_name("linked");
        run(
            repo,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "main"],
        );
        let linked = at(&linked);
        fs::remove_dir_all(&linked).unwrap();
        run(
            repo.parent().unwrap(),
            &["clone", "-q", "-b", "main", "repo", "linked"],
        );
        assert!(!merge_in(repo, &linked, "main", &local, &remote).unwrap());
        assert_eq!(run(&linked, &["rev-parse", "HEAD"]), local);
    }

    #[test]
    fn sync_and_undo_say_so_when_a_checkout_slips_in_before_their_write() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "remote"]);
        let remote = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "local"]);
        let local = run(&repo, &["rev-parse", "HEAD"]);
        run(&repo, &["switch", "-q", "--detach"]);
        let request = Request {
            branch: "main".into(),
            local_oid: local.clone(),
            remote_oid: remote.clone(),
        };
        let flagged = |outcome: Outcome| match outcome {
            Outcome::Done {
                checked_out_after, ..
            } => checked_out_after,
            other => panic!("{other:?}"),
        };
        // Nobody else: neither says a checkout was caught.
        assert!(!flagged(sync(&repo, &request)));
        assert!(!flagged(undo(&repo, &request, "main-backup")));

        // Someone checks `main` out after the last check and before the write: Git moves the
        // branch all the same, so each says the open checkout's files were not changed.
        let racing = |name: &'static str| {
            let (repo, other) = (repo.clone(), dir.path().join(name));
            let race = move || {
                run(
                    &repo,
                    &["worktree", "add", "-q", other.to_str().unwrap(), "main"],
                );
            };
            BEFORE_WRITE.set(Some(Box::new(race)));
        };
        racing("during-sync");
        assert!(flagged(sync(&repo, &request)));
        BEFORE_WRITE.set(None);
        assert_eq!(tip(&repo, "refs/heads/main"), Some(remote.clone()));
        // The checkout goes, so Undo's own checks pass and only its write is raced.
        run(&repo, &["worktree", "remove", "--force", "during-sync"]);
        racing("during-undo");
        assert!(flagged(undo(&repo, &request, "main-backup-2")));
        BEFORE_WRITE.set(None);
        assert_eq!(tip(&repo, "refs/heads/main"), Some(local));
    }
}
