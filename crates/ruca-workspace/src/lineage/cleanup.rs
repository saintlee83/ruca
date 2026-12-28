//! What a review of the worktrees that could go says about each, read from local Git only: no
//! fetch, and no program the repository names (hooks, filters, fsmonitor).
use super::*;
use crate::comparison::{self, Base};
use std::{
    fs,
    io::Seek,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

mod size;
pub use size::{Size, size};

/// Where the work of a branch is, seen from the branch it would be merged into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Landed {
    /// Every change is in this branch, also after a squash or a rebase.
    Merged(String),
    /// It never had a commit of its own beyond this branch.
    Unchanged(String),
    No(String),
    /// No base is known, or it could not be compared.
    Unknown,
}

pub struct Evidence {
    pub branch: Option<String>,
    /// Tracked files that differ from the commit.
    pub changed: usize,
    pub untracked: bool,
    /// The ignored files that are the user's, as far as is known. A slash ends a folder.
    pub ignored: Vec<String>,
    /// Ignored too, but certainly made by a build or a tool, which makes it again.
    pub made: Vec<String>,
    /// Files Git was told not to check.
    pub hidden: usize,
    /// Their own state is not read.
    pub submodules: bool,
    pub unfinished: Option<&'static str>,
    pub locked: bool,
    /// The commit all this is about.
    pub head: String,
    /// Commits only this branch, or this detached HEAD, holds.
    pub only_here: u64,
    pub landed: Landed,
}

impl Evidence {
    /// Whether files or an operation in it go with the worktree, as far as Git was asked. What
    /// a build makes again is not among them.
    pub fn local_work(&self) -> bool {
        self.changed > 0
            || self.untracked
            || !self.ignored.is_empty()
            || self.hidden > 0
            || self.unfinished.is_some()
    }
}

/// The branch a project's work is merged into: its full name, and its commit.
pub struct Target {
    pub(super) reference: String,
    pub(super) commit: String,
}

impl Target {
    pub(super) fn short(&self) -> &str {
        self.reference
            .strip_prefix("refs/heads/")
            .or_else(|| self.reference.strip_prefix("refs/remotes/"))
            .unwrap_or(&self.reference)
    }
}

struct Reader<'a> {
    path: &'a Path,
    config: Vec<String>,
    stop: &'a AtomicBool,
}

impl Reader<'_> {
    /// The output, or None when Git ended with 1, its answer for "no" or "nothing".
    fn ask(&self, args: &[&str]) -> io::Result<Option<Vec<u8>>> {
        // Files, not pipes: Git can then be waited for, and ended, without reading along.
        let (mut out, mut err) = (tempfile::tempfile()?, tempfile::tempfile()?);
        let mut command = comparison::command(self.path);
        for value in &self.config {
            command.args(["-c", value]);
        }
        let mut child = command
            .args(args)
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?)
            .spawn()?;
        let status = loop {
            if self.stop.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::Interrupted, "it was stopped"));
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let read = |file: &mut fs::File| {
            let mut bytes = vec![];
            file.rewind()?;
            file.read_to_end(&mut bytes).map(|_| bytes)
        };
        if status.code() == Some(1) {
            return Ok(None);
        }
        let stderr = read(&mut err)?;
        let said = String::from_utf8_lossy(&stderr);
        // Git goes on as if nothing was in there.
        if let Some(why) = said
            .lines()
            .find(|l| l.contains("could not open directory"))
        {
            return Err(io::Error::other(why.to_owned()));
        }
        git::checked(std::process::Output {
            status,
            stdout: read(&mut out)?,
            stderr,
        })
        .map(Some)
    }

    fn read(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        self.ask(args)?
            .ok_or_else(|| io::Error::other(format!("Git {} failed", args[0])))
    }

    fn line(&self, args: &[&str]) -> io::Result<String> {
        Ok(git::git_line(&self.read(args)?)?.trim().to_owned())
    }

    /// Turns off the filters the configuration names. A file only they could tell to be
    /// unchanged then counts as changed.
    fn without_filters(mut self) -> io::Result<Self> {
        let names = self
            .ask(&[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^filter\.",
            ])?
            .unwrap_or_default();
        for name in names.split(|b| *b == 0).filter(|name| !name.is_empty()) {
            let name = std::str::from_utf8(name).map_err(io::Error::other)?;
            let value = match name.rsplit('.').next() {
                Some("clean" | "smudge" | "process") => "",
                Some("required") => "false",
                _ => continue,
            };
            if name.contains('=') {
                return Err(invalid("a Git filter has a name that cannot be turned off"));
            }
            self.config.push(format!("{name}={value}"));
        }
        Ok(self)
    }

    fn count(&self, args: &[&str]) -> io::Result<u64> {
        self.line(args)?.parse().map_err(io::Error::other)
    }

    fn landed(&self, target: &Target, head: &str, branch: Option<&str>) -> io::Result<Landed> {
        let short = target.short();
        // Against itself, or its own copy on a remote, a branch would always look merged.
        let own = target
            .reference
            .strip_prefix("refs/remotes/")
            .and_then(|name| name.split_once('/'))
            .map_or(short, |(_, name)| name);
        if branch == Some(own) {
            return Ok(Landed::Unknown);
        }
        let commit = &target.commit;
        if self.count(&["rev-list", "--count", &format!("{commit}..{head}")])? == 0 {
            // A branch that moved since it was made had work.
            let moved = match branch {
                Some(branch) => {
                    let log = format!("refs/heads/{branch}");
                    self.count(&["rev-list", "-g", "--count", &log, "--"])
                        .is_ok_and(|n| n > 1)
                }
                None => false,
            };
            return Ok(if moved {
                Landed::Merged(short.to_owned())
            } else {
                Landed::Unchanged(short.to_owned())
            });
        }
        let Some(from) = self.ask(&["merge-base", head, commit])? else {
            return Ok(Landed::No(short.to_owned()));
        };
        let from = git::git_line(&from)?;
        // Squashed or rebased: every file it changed is the same in the target today.
        let differ = |a: &str, b: &str| {
            let listed =
                self.read(&["diff-tree", "-r", "-z", "--name-only", "--no-renames", a, b])?;
            io::Result::Ok(
                listed
                    .split(|b| *b == 0)
                    .filter(|name| !name.is_empty())
                    .map(<[u8]>::to_vec)
                    .collect::<BTreeSet<_>>(),
            )
        };
        let ours = differ(from, head)?;
        let same = !ours.is_empty() && ours.is_disjoint(&differ(head, commit)?);
        Ok(if same {
            Landed::Merged(short.to_owned())
        } else {
            Landed::No(short.to_owned())
        })
    }
}

/// When a commit or a switch last moved the HEAD of a linked worktree. Asks no Git.
pub fn last_moved(path: &Path) -> Option<SystemTime> {
    let pointer = fs::read_to_string(path.join(".git")).ok()?;
    let admin = path.join(pointer.strip_prefix("gitdir: ")?.trim_end());
    fs::metadata(admin.join("logs/HEAD")).ok()?.modified().ok()
}

/// Reads one worktree of `project`. Setting `stop` ends it.
pub fn read(
    project: &Project,
    path: &Path,
    target: Option<&Target>,
    stop: &AtomicBool,
) -> io::Result<Evidence> {
    let git = Reader {
        path,
        config: vec![],
        stop,
    }
    .without_filters()?;
    let status = git.read(&[
        "status",
        "--porcelain=v2",
        "--branch",
        "--no-ahead-behind",
        "-z",
        "--no-renames",
        "--ignored",
        "--untracked-files=normal",
        "--ignore-submodules=all",
    ])?;
    let (mut head, mut branch) = (None, None);
    let (mut changed, mut untracked, mut ignored) = (0, false, vec![]);
    for row in status.split(|b| *b == 0).filter(|row| !row.is_empty()) {
        match row[0] {
            b'#' => {
                let row = String::from_utf8_lossy(row);
                if let Some(id) = row.strip_prefix("# branch.oid ") {
                    head = (id != "(initial)").then(|| id.to_owned());
                } else if let Some(name) = row.strip_prefix("# branch.head ") {
                    branch = (name != "(detached)").then(|| name.to_owned());
                }
            }
            b'?' => untracked = true,
            b'!' => ignored.push(String::from_utf8_lossy(row.get(2..).unwrap_or(row)).into_owned()),
            _ => changed += 1,
        }
    }
    let head = head.ok_or_else(|| invalid("it has no commit yet"))?;
    let index = git.read(&["ls-files", "--stage", "-v", "-z"])?;
    let admin = force::admin(path)?;
    let mut unfinished = None;
    for (file, name) in force::UNFINISHED {
        if unfinished.is_none() && admin.join(file).try_exists()? {
            unfinished = Some(name);
        }
    }
    let landed = match target {
        Some(target) => git
            .landed(target, &head, branch.as_deref())
            .unwrap_or(Landed::Unknown),
        None => Landed::Unknown,
    };
    let (ignored, made) = made::apart(path, ignored, &index);
    Ok(Evidence {
        changed,
        untracked,
        ignored,
        made,
        hidden: force::hidden(path, &index).len(),
        submodules: force::submodules(&index).next().is_some(),
        unfinished,
        locked: admin.join("locked").try_exists()?,
        only_here: force::only_here(&project.path, &head, branch.as_deref())?,
        head,
        landed,
        branch,
    })
}

impl Store {
    /// The branch chosen for the project, or else the repository's primary one.
    pub fn cleanup_target(&self, project: &Project) -> Option<Target> {
        let bases = match self.repo_settings(&project.path).ok()?.base_ref {
            Some(name) if name.starts_with("refs/") => vec![Base::Branch(name)],
            Some(name) => ["heads", "remotes"]
                .map(|kind| Base::Branch(format!("refs/{kind}/{name}")))
                .into(),
            None => vec![Base::Primary],
        };
        let (reference, commit) = bases
            .iter()
            .find_map(|base| comparison::resolve(&project.path, base).ok())?;
        Some(Target { reference, commit })
    }
}

#[cfg(test)]
mod tests;
