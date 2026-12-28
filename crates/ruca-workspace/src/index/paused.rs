//! Where a merge, rebase, cherry-pick, revert or `git am` stands that Git stopped in the middle
//! of. It is read from Git's own files, so it is right whoever stopped it or went on with it.
use super::{
    BranchAction, SequenceOperation as Kind, activity, change_branch_online, commit_output,
    conflict, online::Online, reader,
};
use crate::{comparison, git, invalid};
#[cfg(unix)]
use std::io::Write as _;
use std::{collections::BTreeSet, fs, io, path::Path, path::PathBuf, time::SystemTime};

mod sides;
pub use sides::{Side, Sides, sides, stashed};

/// What a stopped operation waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Files are in conflict.
    Conflict,
    /// Nothing is in the way of going on.
    Ready,
    /// The step changes nothing any more.
    Empty,
    /// Git did not do the step, for another reason than a conflict, and can try it again.
    Failed,
    /// Git did not do the step, and would only leave it out.
    Unapplied,
    /// A command between the commits failed, which Git does not run again.
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paused {
    pub kind: Kind,
    pub state: State,
    /// Which step it is at, and of how many. A step that was skipped does not count for a
    /// cherry-pick or revert, where Git keeps no trace of it.
    pub step: Option<(usize, usize)>,
    /// What the step is about: a commit by its short ID and subject, a patch or a command.
    pub what: Option<String>,
    /// The branch that a rebase moves in the end.
    pub branch: Option<String>,
    /// Git set uncommitted changes aside, and brings them back in the end.
    pub autostash: bool,
    /// The step can be left out.
    pub skips: bool,
}

/// Git's own folder of a checkout.
struct Admin<'a> {
    worktree: &'a Path,
    dir: PathBuf,
}

impl Admin<'_> {
    fn has(&self, name: &str) -> bool {
        fs::symlink_metadata(self.dir.join(name)).is_ok()
    }

    fn text(&self, name: &str) -> String {
        let bytes = fs::read(self.dir.join(name)).unwrap_or_default();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }

    fn number(&self, name: &str) -> Option<usize> {
        self.text(name).parse().ok()
    }

    /// What Git answers, or nothing where it can't.
    fn ask(&self, args: &[&str]) -> String {
        let out = comparison::command(self.worktree).args(args).output();
        let out = out.ok().filter(|out| out.status.success());
        let text = out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned());
        text.unwrap_or_default()
    }

    fn head(&self) -> String {
        self.ask(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
    }

    fn named(&self, commit: &str) -> Option<String> {
        if commit.is_empty() {
            return None;
        }
        let show = ["log", "-1", "--no-show-signature", "--no-color"];
        let how = ["--encoding=UTF-8", "--format=%h %s", commit, "--"];
        let named = self.ask(&[show, how].concat());
        (!named.is_empty()).then_some(named)
    }

    /// Whether what is staged differs from `tree`.
    fn staged(&self, tree: &str) -> bool {
        let same = reader(self.worktree)
            .and_then(|mut git| {
                git.args(["diff-index", "--cached", "--quiet", tree, "--"])
                    .status()
            })
            .is_ok_and(|status| status.success());
        !same
    }

    /// The files with staged changes, or else those with any that is not committed.
    fn changed(&self, staged: bool) -> io::Result<BTreeSet<PathBuf>> {
        let mut diff = comparison::files_command(self.worktree)?;
        diff.args(["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff"]);
        // A reset leaves what is checked out in a submodule.
        diff.arg(["--ignore-submodules=all", "--cached"][usize::from(staged)]);
        let out = git::checked(diff.args(["HEAD", "--"]).output()?)?;
        let names = out.split(|byte| *byte == 0).filter(|name| !name.is_empty());
        Ok(names.map(git::git_path).collect())
    }
}

fn admin(worktree: &Path) -> io::Result<Admin<'_>> {
    let dir = activity::admin(worktree)?;
    Ok(Admin { worktree, dir })
}

fn word(step: &str) -> &str {
    step.split_whitespace().next().unwrap_or_default()
}

/// The steps in a todo list. Labels and resets only prepare the merges among them.
fn steps(list: &str) -> Vec<&str> {
    const STEPS: [&str; 17] = [
        "pick", "p", "revert", "reword", "r", "edit", "e", "squash", "s", "fixup", "f", "merge",
        "m", "exec", "x", "break", "b",
    ];
    let lines = list.lines().map(str::trim);
    lines.filter(|line| STEPS.contains(&word(line))).collect()
}

/// The commit a step of a todo list names, after its options.
fn commit(step: &str) -> Option<&str> {
    let mut words = step.split_whitespace().skip(1);
    let id = words.find(|word| !word.starts_with('-'))?;
    (id.len() >= 4 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

/// The operation Git stopped in the middle of in this checkout, if any.
pub fn read(worktree: &Path) -> io::Result<Option<Paused>> {
    let kind = match activity::conflict_operation(worktree)? {
        "merge" => Kind::Merge,
        "rebase" => Kind::Rebase,
        "cherry-pick" => Kind::CherryPick,
        "revert" => Kind::Revert,
        "git am" => Kind::Am,
        _ => return Ok(None),
    };
    let git = admin(worktree)?;
    let conflicts = !conflict::unmerged(worktree)?.is_empty();
    let mut paused = Paused {
        kind,
        state: State::Ready,
        step: None,
        what: None,
        branch: None,
        autostash: [
            "MERGE_AUTOSTASH",
            "rebase-merge/autostash",
            "rebase-apply/autostash",
        ]
        .iter()
        .any(|name| git.has(name)),
        skips: false,
    };
    match kind {
        Kind::Merge => {}
        Kind::Rebase if git.has("rebase-merge") => rebase(&git, conflicts, &mut paused),
        Kind::Rebase | Kind::Am => patches(&git, &mut paused),
        Kind::CherryPick | Kind::Revert => picks(&git, conflicts, &mut paused),
    }
    if conflicts {
        paused.state = State::Conflict;
    }
    Ok(Some(paused))
}

fn rebase(git: &Admin, conflicts: bool, paused: &mut Paused) {
    let branch = git.text("rebase-merge/head-name");
    paused.branch = branch.strip_prefix("refs/heads/").map(str::to_owned);
    let (done, todo) = (
        git.text("rebase-merge/done"),
        git.text("rebase-merge/git-rebase-todo"),
    );
    let (mut done, todo) = (steps(&done), steps(&todo));
    // A step is there once more for each time it was tried again.
    done.dedup();
    let Some(last) = done.last().copied() else {
        return;
    };
    let stopped = git.has("rebase-merge/stopped-sha");
    let again = !stopped && todo.first() == Some(&last);
    paused.step = Some((done.len(), done.len() + todo.len() - usize::from(again)));
    let command = matches!(word(last), "exec" | "x");
    paused.what = if command {
        last.split_once(' ').map(|(_, command)| command.to_owned())
    } else {
        commit(last).and_then(|id| git.named(id))
    };
    if again {
        // Its `--skip` does the step again as well.
        paused.state = State::Failed;
    } else if command {
        paused.state = State::Command;
    } else if stopped {
        let amends = git.has("rebase-merge/amend");
        if conflicts || git.staged("HEAD") {
            // The commit is there already where only a change to it was asked for.
            let there = amends && matches!(word(last), "edit" | "e" | "reword" | "r");
            paused.skips = !there;
        } else if !amends && !by_hand(git) {
            paused.state = State::Empty;
            paused.skips = true;
        }
    }
}

/// Whether the newest commit is one that the user made after the rebase stopped.
fn by_hand(git: &Admin) -> bool {
    let log = ["log", "--walk-reflogs", "--no-show-signature"];
    let last = git.ask(&[&log[..], &["-1", "--format=%gs", "HEAD", "--"]].concat());
    ["commit", "cherry-pick", "revert", "merge"]
        .iter()
        .any(|how| last.starts_with(how))
}

/// A `git am`, and a rebase that goes by patches.
fn patches(git: &Admin, paused: &mut Paused) {
    let branch = git.text("rebase-apply/head-name");
    paused.branch = branch.strip_prefix("refs/heads/").map(str::to_owned);
    paused.step = git
        .number("rebase-apply/next")
        .zip(git.number("rebase-apply/last"));
    let info = git.text("rebase-apply/info");
    let subject = info.lines().find_map(|line| line.strip_prefix("Subject: "));
    let commit = git.named(&git.text("rebase-apply/original-commit"));
    paused.what = commit.or(subject.map(str::to_owned));
    paused.skips = true;
    if !git.staged("HEAD") {
        paused.state = match paused.kind {
            Kind::Am => State::Unapplied,
            _ => State::Empty,
        };
    }
}

fn marker(kind: Kind) -> &'static str {
    match kind {
        Kind::Revert => "REVERT_HEAD",
        _ => "CHERRY_PICK_HEAD",
    }
}

fn picks(git: &Admin, conflicts: bool, paused: &mut Paused) {
    let list = git.text("sequencer/todo");
    let todo = steps(&list);
    let (current, head) = (git.text(marker(paused.kind)), git.head());
    // The first step stays on the list when the user commits it, or when Git could not do it.
    let by_hand = current.is_empty() && !conflicts && head != git.text("sequencer/abort-safety");
    if !todo.is_empty() {
        let since = format!("{}..{head}", git.text("sequencer/head"));
        let made = git.ask(&["rev-list", "--count", &since, "--"]);
        let made = made.parse::<usize>().unwrap_or(0);
        let before = made - usize::from(by_hand && made > 0);
        paused.step = Some((before + 1, before + todo.len()));
    }
    if by_hand {
        return;
    }
    paused.skips = true;
    paused.what = if current.is_empty() {
        todo.first().and_then(|step| git.named(commit(step)?))
    } else {
        git.named(&current)
    };
    let settled = |line: &str| {
        line.split_once(' ')
            .is_some_and(|(_, of)| of == "Conflicts:")
    };
    if current.is_empty() {
        // The options of the whole would not be those of a step that is done on its own.
        paused.state = match git.has("sequencer/opts") {
            true => State::Unapplied,
            false => State::Failed,
        };
    } else if !git.staged("HEAD") {
        paused.state = State::Empty;
    } else if !git.text("MERGE_MSG").lines().any(settled) {
        paused.state = State::Failed;
    }
}

/// Prepares a step that Git did not do for its `--continue`, which alone refuses it, or goes on
/// without it.
pub(super) fn again(worktree: &Path, kind: Kind, online: Option<&Online>) -> io::Result<()> {
    let Some(paused) = read(worktree)?.filter(|paused| paused.kind == kind) else {
        return Ok(());
    };
    let git = admin(worktree)?;
    let undone = git.text(marker(kind)).is_empty();
    match (paused.state, kind) {
        (State::Failed, Kind::Rebase) if git.staged("HEAD") => {
            // Only what Git itself staged for the step can go, as the step brings it back.
            if git.staged("AUTO_MERGE") {
                return Err(invalid(
                    "What is staged is not only what this step changes. Commit it or unstage it first, so that it is not lost.",
                ));
            }
            let mut reset = git::git(worktree);
            git::checked(reset.args(["reset", "--quiet", "--merge"]).output()?).map(drop)
        }
        (State::Failed, Kind::CherryPick | Kind::Revert) if undone => {
            let list = git.text("sequencer/todo");
            let first = steps(&list).first().and_then(|step| commit(step));
            let Some(commit) = first else {
                return Ok(());
            };
            let mut step = git::git(worktree);
            step.env("GIT_EDITOR", "true");
            match kind {
                Kind::Revert => step.args(["revert", "--no-edit", commit]),
                _ => step.args(["cherry-pick", commit]),
            };
            commit_output::run(step, online).map(drop)
        }
        (State::Unapplied, Kind::CherryPick | Kind::Revert) => Err(invalid(
            "Git did not do this step, and would go on without it. Skip it, abort, or do it in a terminal before you continue.",
        )),
        _ => Ok(()),
    }
}

/// Puts the step of a rebase back on its list that Git took off as it began, and in which it was
/// then stopped: Git itself would go on without that commit. One that is there after all is left
/// out by Git as it comes to it.
#[cfg(unix)]
pub(super) fn reschedule(worktree: &Path) -> io::Result<()> {
    const LIST: &str = "rebase-merge/git-rebase-todo";
    let git = admin(worktree)?;
    let (done, list) = (git.text("rebase-merge/done"), git.text(LIST));
    let put_back = |step: &str| {
        let mut file = tempfile::NamedTempFile::new_in(git.dir.join("rebase-merge"))?;
        writeln!(file, "{step}")?;
        // As it is, with names that are no text.
        file.write_all(&fs::read(git.dir.join(LIST))?)?;
        file.persist(git.dir.join(LIST))?;
        Ok(())
    };
    // These can be done twice, and without one the next commits go to another place.
    if let Some(last) = done.lines().map(str::trim).rfind(|line| !line.is_empty())
        && matches!(
            word(last),
            "label" | "l" | "reset" | "t" | "update-ref" | "u"
        )
    {
        return put_back(last);
    }
    let Some(last) = steps(&done).last().copied() else {
        return Ok(());
    };
    let Some(id) = commit(last).filter(|_| !matches!(word(last), "exec" | "x")) else {
        return Ok(());
    };
    // Git itself knows where it is after a conflict and where it could not do the step.
    if git.has("rebase-merge/stopped-sha") || steps(&list).first() == Some(&last) {
        return Ok(());
    }
    let id = git.ask(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{id}^{{commit}}"),
    ]);
    let made = [
        "rebase-merge/rewritten-list",
        "rebase-merge/rewritten-pending",
    ]
    .iter()
    .any(|name| git.text(name).lines().any(|line| line.starts_with(&id)));
    // The second is for one that was taken over as it is.
    if made || crate::local_base::ancestor(worktree, &id, "HEAD")? {
        return Ok(());
    }
    put_back(last)
}

/// The ways on that throw something away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    Skip,
    Abort,
}

/// What a [`Leave`] takes away, to be shown before it is done.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub leave: Leave,
    pub paused: Paused,
    /// The files whose uncommitted changes go.
    pub files: Vec<String>,
    /// The last of the commits that an abort takes off the branch again.
    pub undone: Option<String>,
    /// An abort leaves the commits it made there, as the user committed on them meanwhile.
    pub stays: bool,
    head: String,
    /// The size and time of each file, by which a later change to it shows.
    seen: Vec<Option<(u64, Option<SystemTime>)>>,
}

pub fn plan(worktree: &Path, leave: Leave) -> io::Result<Plan> {
    let paused = read(worktree)?.filter(|paused| leave == Leave::Abort || paused.skips);
    let paused = paused.ok_or_else(|| invalid("There is nothing left to skip or abort here."))?;
    let git = admin(worktree)?;
    let mut files = git.changed(true)?;
    let rebase = paused.kind == Kind::Rebase;
    if rebase {
        // It resets all files. The others keep changes to files that they do not touch.
        files.extend(git.changed(false)?);
    }
    let head = git.head();
    let (start, safe) = match paused.kind {
        Kind::Rebase if git.has("rebase-merge") => ("rebase-merge/onto", ""),
        Kind::Rebase => ("rebase-apply/onto", ""),
        Kind::Am => ("ORIG_HEAD", "rebase-apply/abort-safety"),
        _ => ("sequencer/head", "sequencer/abort-safety"),
    };
    let start = git.text(start);
    // Unless it is a rebase, Git leaves the branch where the user committed on it meanwhile.
    let made = leave == Leave::Abort && !start.is_empty() && start != head;
    let goes = made && (rebase || head == git.text(safe));
    let seen = |file: &PathBuf| {
        let found = fs::symlink_metadata(worktree.join(file)).ok()?;
        Some((found.len(), found.modified().ok()))
    };
    Ok(Plan {
        leave,
        undone: goes.then(|| git.named(&head)).flatten(),
        stays: made && !goes,
        seen: files.iter().map(seen).collect(),
        files: files
            .iter()
            .map(|file| file.display().to_string())
            .collect(),
        paused,
        head,
    })
}

impl Plan {
    /// Does it, unless something changed since it was shown.
    pub fn run(&self, worktree: &Path) -> io::Result<String> {
        self.run_online(worktree, None)
    }

    /// [`Self::run`] that `online` can stop, as [`change_branch_online`] says.
    pub fn run_online(&self, worktree: &Path, online: Option<&Online>) -> io::Result<String> {
        if plan(worktree, self.leave)? != *self {
            return Err(invalid(
                "Something changed since this was shown, so nothing was done. Look again.",
            ));
        }
        let kind = self.paused.kind;
        change_branch_online(
            worktree,
            match self.leave {
                Leave::Skip => BranchAction::Skip(kind),
                Leave::Abort => BranchAction::Abort(kind),
            },
            online,
        )
    }
}

/// Refuses an abort of a rebase that would overwrite ignored files as it goes back.
pub(super) fn check_abort(worktree: &Path) -> io::Result<()> {
    let git = admin(worktree)?;
    let before = ["rebase-merge/orig-head", "rebase-apply/orig-head"].map(|name| git.text(name));
    match before.iter().find(|id| !id.is_empty()) {
        Some(id) => super::keep::ignored_files(worktree, "HEAD", id),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
