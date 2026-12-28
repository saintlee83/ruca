//! What goes with the submodules of a linked worktree. Git keeps their repositories in its own
//! folder for the worktree, so their commits go too, unlike those of the worktree itself. Each
//! repository is found and read, also one that is nested, embedded in its checkout, or not
//! checked out any more. No remote is asked, and no program starts that a submodule names.
use super::*;
use crate::comparison::{self, filters};
use force::{Lost, MADE, named};
use std::{fs, io::Seek, io::Write, process::Command};

/// One submodule, and what would be lost with it.
#[derive(Clone, Debug, Serialize, Hash, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Submodule {
    /// Its folder in the worktree, or for one that is not checked out its name in Git's data.
    pub name: String,
    pub checked_out: bool,
    /// By their path in the submodule.
    pub lost: Vec<Lost>,
    /// Commits of its branches, tags, stashes, HEAD and their logs that no branch of a remote
    /// has, as far as was fetched. A remote that goes with the worktree, or is gone, has none.
    pub unpushed: u64,
    /// The first of them.
    pub newest: Vec<String>,
    pub unfinished: Option<&'static str>,
}

impl Submodule {
    /// Whether anything goes with it that is not on a remote, build output included.
    pub fn loses(&self) -> bool {
        !self.lost.is_empty() || self.unpushed > 0 || self.unfinished.is_some()
    }

    /// The lines that name what goes for good. [`Self::made`] has the build output.
    pub fn losses(&self) -> Vec<String> {
        let own = self.lost.iter().filter(|lost| lost.kind != MADE);
        let mut lines: Vec<_> = own.map(Lost::line).collect();
        lines.extend(self.unfinished.map(|name| format!("An unfinished {name}")));
        if self.unpushed > 0 {
            let what = match self.unpushed {
                1 => "1 commit is".to_owned(),
                n => format!("{n} commits are"),
            };
            let newest = named(&self.newest, self.unpushed as usize);
            lines.push(format!(
                "{what} on none of its remotes, as last fetched: {newest}"
            ));
        }
        let name = &self.name;
        lines
            .iter()
            .map(|l| format!("Submodule {name}: {l}"))
            .collect()
    }

    /// The build output in it, by its path in the worktree.
    pub fn made(&self) -> impl Iterator<Item = String> {
        let made = self.lost.iter().filter(|lost| lost.kind == MADE);
        made.flat_map(|lost| &lost.files)
            .map(|file| format!("{}/{file}", self.name))
    }
}

/// The submodules an index lists.
pub(super) fn listed(index: &[u8]) -> impl Iterator<Item = PathBuf> {
    let rows = index.split(|b| *b == 0);
    rows.filter(|row| row.get(1..).is_some_and(|row| row.starts_with(b" 160000 ")))
        .filter_map(|row| row.splitn(2, |b| *b == b'\t').nth(1))
        .map(git::git_path)
}

/// Git for one submodule: it reads the repository in `data` and the files in `work`, whatever
/// the submodule's own configuration says of either.
struct Repository<'a> {
    workspace: &'a Path,
    data: &'a Path,
    work: Option<&'a Path>,
    /// Git's own folder for the worktree, which goes with it.
    admin: &'a Path,
    options: Vec<String>,
}

impl<'a> Repository<'a> {
    fn open(
        workspace: &'a Path,
        admin: &'a Path,
        data: &'a Path,
        work: Option<&'a Path>,
    ) -> io::Result<Self> {
        let mut this = Self {
            workspace,
            data,
            work,
            admin,
            options: vec![],
        };
        this.options = filters::off_in(&|| this.git(), workspace)?;
        Ok(this)
    }

    fn git(&self) -> Command {
        let git = git::git_at(self.workspace, self.work.unwrap_or(self.data));
        let mut git = branch::unreplaced(comparison::quiet(git));
        // A Git that does not know GIT_NO_LAZY_FETCH must not ask a remote either.
        git.env("GIT_ALLOW_PROTOCOL", "")
            .arg("--git-dir")
            .arg(self.data)
            .args(["--work-tree=.", "-c", "core.untrackedCache=false"])
            .args(&self.options);
        git
    }

    fn read(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        whole(self.git().args(args).output()?)
    }

    fn head(&self) -> io::Result<Option<String>> {
        let out = self
            .git()
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .output()?;
        if out.status.code() == Some(1) {
            return Ok(None);
        }
        Ok(Some(git::git_line(&git::checked(out)?)?.to_owned()))
    }

    /// Its remote branches that something else has too. Anyone can write such a name, and a remote
    /// can be another submodule here.
    fn remotes(&self) -> io::Result<Vec<String>> {
        let listed = self.read(&["remote", "-v"])?;
        let mut names = BTreeMap::new();
        for line in String::from_utf8_lossy(&listed).lines() {
            let (name, rest) = line.split_once('\t').unwrap_or((line, ""));
            let kept = rest
                .rsplit_once(" (fetch)")
                .or(rest.rsplit_once(" (push)"))
                .is_some_and(|(url, _)| self.outlives(url));
            *names.entry(name.to_owned()).or_insert(true) &= kept;
        }
        names.retain(|name, kept| *kept && !name.contains(['*', '?', '[', '\\']));
        let globs = names.keys().map(|n| format!("--glob=refs/remotes/{n}/*"));
        Ok(globs.collect())
    }

    /// Whether what is at `url` is still there once the worktree is gone, as far as this computer
    /// can tell.
    fn outlives(&self, url: &str) -> bool {
        let file = url.strip_prefix("file://");
        let host = url.split('/').next().is_some_and(|host| host.contains(':'));
        if file.is_none() && host && !Path::new(url).is_absolute() {
            return true;
        }
        let at = self.work.unwrap_or(self.data).join(file.unwrap_or(url));
        let goes = |at: &Path| at.starts_with(self.workspace) || at.starts_with(self.admin);
        crate::canonical_path(&at).is_ok_and(|at| !goes(&at))
    }

    /// How many commits no remote branch has, and the first of them.
    fn unpushed(&self, head: Option<&str>) -> io::Result<(u64, Vec<String>)> {
        readable(&self.data.join("logs"))?;
        let remotes = self.remotes()?;
        let mut logged = tempfile::tempfile()?;
        // Git finds no log of a HEAD without a commit. Then all logs count, those of the remote
        // branches too.
        let every = match head {
            Some(_) => {
                let log = ["rev-list", "-g", "HEAD", "--branches"];
                let stash = ["--glob=refs/stas[h]", "--"];
                logged.write_all(&self.read(&[log.as_slice(), &stash].concat())?)?;
                None
            }
            None => Some("--reflog"),
        };
        let mut ask = |how: &[&str]| {
            logged.rewind()?;
            let mut git = self.git();
            git.arg("rev-list").args(how).args(["--stdin", "--all"]);
            git.args(every).arg("--not").args(&remotes);
            whole(git.stdin(logged.try_clone()?).output()?)
        };
        let count = ask(&["--count"])?;
        let count = git::git_line(&count)?.parse().map_err(io::Error::other)?;
        if count == 0 {
            return Ok((0, vec![]));
        }
        let newest = ask(&["--max-count=3", "--format=%h %s"])?;
        let newest = String::from_utf8_lossy(&newest);
        let newest = newest.lines().filter(|line| !line.starts_with("commit "));
        let newest = newest.map(|line| line.chars().take(80).collect());
        Ok((count, newest.collect()))
    }

    /// What it holds, and what its index lists.
    fn look(&self, name: String) -> io::Result<(Submodule, Vec<u8>)> {
        let head = self.head()?;
        let (lost, index) = match self.work {
            Some(work) => {
                let index = self.read(&["ls-files", "--stage", "-v", "-z"])?;
                let lost = force::lost(work, &index, |args| self.read(args))?;
                (lost, index)
            }
            None => {
                let files = registration::staged(self.data, head.as_deref(), || self.git())?;
                let kind = "staged";
                (
                    Vec::from_iter((!files.is_empty()).then_some(Lost { kind, files })),
                    vec![],
                )
            }
        };
        let (unpushed, newest) = self.unpushed(head.as_deref())?;
        let found = Submodule {
            name,
            checked_out: self.work.is_some(),
            lost,
            unpushed,
            newest,
            unfinished: force::unfinished(self.data)?,
        };
        Ok((found, index))
    }
}

/// What Git said, unless it left something out, such as a branch or a folder it cannot read.
fn whole(output: std::process::Output) -> io::Result<Vec<u8>> {
    let said = String::from_utf8_lossy(&output.stderr);
    let mut lines = said.lines();
    let left_out =
        |line: &&str| line.starts_with("error:") || line.contains("could not open directory");
    if output.status.success()
        && let Some(why) = lines.find(left_out)
    {
        return Err(io::Error::other(why.to_owned()));
    }
    git::checked(output)
}

/// What is at `path` itself, if anything.
fn entry(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        // A file in place of a folder above it.
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => Ok(None),
        Err(e) => Err(force::at(path, e)),
    }
}

/// Adds the repository in `data` and those of its own submodules.
fn add(data: PathBuf, found: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    let trees = data.join("worktrees");
    let tree = match entry(&trees)? {
        Some(_) => fs::read_dir(&trees)?.next().transpose()?,
        None => None,
    };
    if let Some(tree) = tree {
        let at = fs::read_to_string(tree.path().join("gitdir")).unwrap_or_default();
        let at = Path::new(at.trim_end());
        return Err(invalid(format!(
            "the submodule data in {} also serves another checkout, at {}. Remove that with git worktree remove, or with git worktree prune if it is gone",
            data.display(),
            at.parent().unwrap_or(at).display()
        )));
    }
    if entry(&data.join("commondir"))?.is_some() {
        return Err(invalid(format!(
            "the submodule data in {} belongs to another repository",
            data.display()
        )));
    }
    // Older versions of Git put `lib/extra` into the repository of `lib`.
    let mut within = vec![];
    repositories(&data, &mut within)?;
    let modules = data.join("modules");
    found.insert(data);
    scan(&modules, found)?;
    within.retain(|data| !found.contains(data));
    within.into_iter().try_for_each(|data| add(data, found))
}

fn is_repository(path: &Path) -> io::Result<bool> {
    for part in ["HEAD", "objects", "refs"] {
        if entry(&path.join(part))?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Every repository below one of Git's folders, however it came there.
fn repositories(folder: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let rows = match fs::read_dir(folder) {
        // Not there, or gone meanwhile.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        rows => rows.map_err(|e| force::at(folder, e))?,
    };
    for row in rows {
        let row = row?;
        // What Git itself fills with many folders.
        let many = ["objects", "refs", "logs", "lfs"].iter();
        if !row.file_type()?.is_dir() || many.into_iter().any(|name| row.file_name() == *name) {
            continue;
        }
        let path = row.path();
        if is_repository(&path)? {
            out.push(path.clone());
        }
        repositories(&path, out)?;
    }
    Ok(())
}

/// Refuses when the submodule of another checkout has its commits only here, as after
/// `git submodule update --reference`. Its repository would be broken.
fn lends(path: &Path, admin: &Path) -> io::Result<()> {
    let Some(common) = admin.ancestors().nth(2) else {
        return Ok(());
    };
    let mut others = vec![common.to_owned()];
    for folder in ["modules", "worktrees"] {
        repositories(&common.join(folder), &mut others)?;
    }
    for other in others.iter().filter(|other| !other.starts_with(admin)) {
        let objects = other.join("objects");
        let Ok(borrowed) = fs::read(objects.join("info/alternates")) else {
            continue;
        };
        for from in borrowed.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let from = crate::canonical_path(&objects.join(git::git_path(from)));
            if from.is_ok_and(|at| at.starts_with(path) || at.starts_with(admin)) {
                return Err(invalid(format!(
                    "the repository in {} reads commits from a submodule of this workspace. Run git repack -a -d there and delete its file objects/info/alternates first",
                    other.display()
                )));
            }
        }
    }
    Ok(())
}

/// Finds the repositories in one of Git's `modules` folders. A name with slashes has folders of
/// its own there.
fn scan(modules: &Path, found: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    let unknown = |path: &Path| {
        invalid(format!(
            "Git keeps something unknown among the data of its submodules, at {}",
            path.display()
        ))
    };
    match entry(modules)? {
        None => return Ok(()),
        Some(meta) if !meta.is_dir() => return Err(unknown(modules)),
        Some(_) => (),
    }
    for row in fs::read_dir(modules).map_err(|e| force::at(modules, e))? {
        let row = row?;
        let (path, kind) = (row.path(), row.file_type()?);
        if !kind.is_dir() {
            return Err(unknown(&path));
        }
        if is_repository(&path)? {
            add(path, found)?;
        } else {
            scan(&path, found)?;
        }
    }
    Ok(())
}

/// As Git writes it, on Windows too.
fn shown(path: &Path) -> String {
    let path = path.display().to_string();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path
    }
}

/// Whether `at` is a folder below `root` that no link leads to.
fn folder(root: &Path, at: &Path) -> io::Result<bool> {
    let mut path = root.to_owned();
    for part in at {
        path.push(part);
        if !entry(&path)?.is_some_and(|meta| meta.is_dir()) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Git leaves out a log that it may not read, and does not say so.
fn readable(logs: &Path) -> io::Result<()> {
    if entry(logs)?.is_none() {
        return Ok(());
    }
    for row in fs::read_dir(logs).map_err(|e| force::at(logs, e))? {
        let row = row?;
        let path = row.path();
        if row.file_type()?.is_dir() {
            readable(&path)?;
        } else {
            fs::File::open(&path).map_err(|e| force::at(&path, e))?;
        }
    }
    Ok(())
}

fn files(folder: &Path, below: &str, out: &mut Vec<String>) -> io::Result<()> {
    for row in fs::read_dir(folder).map_err(|e| force::at(folder, e))? {
        let row = row?;
        let name = format!("{below}{}", row.file_name().to_string_lossy());
        if row.file_type()?.is_dir() {
            files(&row.path(), &format!("{name}/"), out)?;
        } else {
            out.push(name);
        }
    }
    out.sort();
    Ok(())
}

/// Every submodule of the linked worktree at `path`, whose index is given, or why one cannot be
/// judged. `inside` are the repositories found in its folder. One that is not a submodule of it
/// is an error: nobody looked into that.
pub(super) fn read(
    path: &Path,
    index: &[u8],
    inside: &BTreeSet<PathBuf>,
) -> io::Result<Vec<Submodule>> {
    let admin = crate::canonical_path(&force::admin(path)?)?;
    let modules = admin.join("modules");
    let mut repositories = BTreeSet::new();
    scan(&modules, &mut repositories)?;
    let look = |data: &Path, work: Option<&Path>, name: String| {
        Repository::open(path, &admin, data, work)
            .and_then(|git| git.look(name.clone()))
            .map_err(|e| io::Error::other(format!("Git cannot read its submodule {name}: {e}")))
    };
    let (mut list, mut seen) = (vec![], BTreeSet::new());
    // Files of a commit can look like a repository, as in the tests of libgit2.
    let heads = |at: &Path, index: &[u8]| -> Vec<PathBuf> {
        let rows = index.split(|b| *b == 0);
        let names = rows.filter_map(|row| row.splitn(2, |b| *b == b'\t').nth(1));
        let folders = names.filter_map(|name| name.strip_suffix(b"/HEAD"));
        folders
            .map(|folder| at.join(git::git_path(folder)))
            .collect()
    };
    let mut examples = BTreeSet::from_iter(heads(Path::new(""), index));
    let mut next: Vec<_> = listed(index).collect();
    // One that its parent does not list any more, as after a switch to another branch.
    let mut strays = inside.iter();
    loop {
        let (at, stray) = match next.pop() {
            Some(at) => (at, false),
            None => match strays.next() {
                Some(at) => (at.clone(), true),
                None => break,
            },
        };
        if !seen.insert(at.clone()) || !folder(path, &at)? {
            continue;
        }
        let name = shown(&at);
        let work = path.join(&at);
        let pointer = work.join(".git");
        let other = || {
            invalid(format!(
                "it contains another repository at {name}. Move that out first"
            ))
        };
        let data = match entry(&pointer)? {
            None if stray && examples.contains(&at) => continue,
            None if inside.contains(&at) => return Err(other()),
            None => {
                // Neither the worktree's status nor `git worktree remove` sees them.
                let mut found = vec![];
                files(&work, "", &mut found)?;
                if !found.is_empty() {
                    list.push(Submodule {
                        name,
                        checked_out: false,
                        lost: vec![Lost {
                            kind: "untracked",
                            files: found,
                        }],
                        unpushed: 0,
                        newest: vec![],
                        unfinished: None,
                    });
                }
                continue;
            }
            Some(meta) if meta.is_dir() && !stray => {
                let data = crate::canonical_path(&pointer)?;
                add(data.clone(), &mut repositories)?;
                Some(data)
            }
            Some(meta) if meta.is_file() => fs::read_to_string(&pointer).ok().and_then(|text| {
                let data = text
                    .strip_prefix("gitdir: ")?
                    .trim_end_matches(['\r', '\n']);
                crate::canonical_path(&work.join(data)).ok()
            }),
            Some(_) => None,
        };
        let Some(data) = data.filter(|data| repositories.remove(data)) else {
            return Err(if stray {
                other()
            } else {
                invalid(format!(
                    "the Git data of its submodule {name} is not where Git keeps it for this workspace, or serves two of them. Move that submodule out first"
                ))
            });
        };
        let (found, index) = look(&data, Some(&work), name)?;
        examples.extend(heads(&at, &index));
        next.extend(listed(&index).map(|inner| at.join(inner)));
        list.push(found);
    }
    if !list.is_empty() || !repositories.is_empty() {
        lends(path, &admin)?;
    }
    for data in repositories {
        let name = data.strip_prefix(&modules).or(data.strip_prefix(path));
        let name = shown(name.unwrap_or(&data));
        list.push(look(&data, None, name)?.0);
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

#[cfg(test)]
mod tests;
