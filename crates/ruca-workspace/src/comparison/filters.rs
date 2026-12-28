//! Git gives a file of the working tree to a program before it compares it, when an attribute of
//! the file names a filter and a configuration says which program that is. The attributes come
//! with the repository, so only a filter that the user set up for all their repositories, as
//! `git lfs install` does, may start one. A repository's own may too where it is exactly the usual
//! command of Git LFS or git-crypt, and the user has that program.
use super::command;
use crate::{canonical_path, diagnostics::locate, git, invalid};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsStr,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// For questions that Git answers at once.
const LIMIT: Duration = Duration::from_secs(30);

/// How Git compares files without starting what the repository names.
pub struct Off {
    /// Options for Git, before its command.
    pub options: Vec<String>,
    /// The filters that do not run. A file that only one of them could tell to be unchanged counts
    /// as changed.
    pub filters: BTreeSet<String>,
}

/// What turns off the filters which the repository's own configuration names, with `nested` also
/// those of its submodules, and its hooks: a diff that refreshes the index runs one. A filter that
/// the user has under the same name stays as the user set it.
pub fn off(path: &Path, nested: bool) -> io::Result<Off> {
    let mut filters = Filters::default();
    let (mut seen, mut next) = (BTreeSet::new(), vec![path.to_owned()]);
    while let Some(path) = next.pop() {
        if seen.insert(canonical_path(&path)?) {
            filters.read(&path)?;
            if nested {
                next.extend(submodules(&path)?);
            }
        }
    }
    let root = match filters.own.values().any(Option::is_some) {
        true => git::root(path)?,
        false => None,
    };
    filters.off_outside(path, root)
}

/// The options of [`off`] for one repository that `git` asks, whose workspace is at `root`.
pub(crate) fn off_in(git: &dyn Fn() -> Command, root: &Path) -> io::Result<Vec<String>> {
    let mut filters = Filters::default();
    filters.ask(git)?;
    let off = filters.off_outside(root, Some(canonical_path(root)?))?;
    Ok(off.options)
}

/// Which of `paths` have a filter that does not run. A discard takes from such a file also what the
/// filter removes, though Git, which runs it, may not call the file changed.
pub fn unfiltered(path: &Path, paths: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let off = off(path, false)?.filters;
    if off.is_empty() || paths.is_empty() {
        return Ok(vec![]);
    }
    let mut names = tempfile::tempfile()?;
    for path in paths {
        names.write_all(path.as_os_str().as_encoded_bytes())?;
        names.write_all(b"\0")?;
    }
    names.rewind()?;
    let mut git = command(path);
    git.args(["check-attr", "--stdin", "-z", "filter"])
        .stdin(names);
    let said = git::checked(git::output_within(&mut git, LIMIT)?)?;
    // For each path in turn: the path, the name of the attribute and its value.
    let values = said.split(|b| *b == 0).skip(2).step_by(3);
    Ok(paths
        .iter()
        .zip(values)
        .filter(|(_, value)| std::str::from_utf8(value).is_ok_and(|name| off.contains(name)))
        .map(|(path, _)| path.clone())
        .collect())
}

/// The program that `git lfs install --local` or git-crypt sets up with this value. These start
/// nothing else to compare a file. Others may: `python -m nbstripout` also runs a `nbstripout.py`
/// of the repository.
fn usual(value: &str) -> Option<&'static str> {
    if let "git-lfs clean -- %f"
    | "git-lfs smudge -- %f"
    | "git-lfs smudge --skip -- %f"
    | "git-lfs filter-process"
    | "git-lfs filter-process --skip" = value
    {
        return Some("git-lfs");
    }
    let options = value.strip_prefix("\"git-crypt\" ")?;
    let key = (options.strip_prefix("clean")).or(options.strip_prefix("smudge"))?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let named = key.strip_prefix(" --key-name=");
    (key.is_empty() || named.is_some_and(|name| name.chars().all(plain))).then_some("git-crypt")
}

/// Whether the shell that Git starts for a filter finds `program` outside of the repository.
fn installed(program: &str, search: &OsStr, repository: &Path) -> bool {
    let outside =
        |path: &Path| canonical_path(path).is_ok_and(|path| !path.starts_with(repository));
    // The shell looks in a relative folder from the repository's.
    let mut dirs = env::split_paths(search).take_while(|dir| dir.is_absolute());
    let found = dirs.find_map(|dir| Some((locate(program, dir.as_os_str())?, dir)));
    found.is_some_and(|(program, dir)| outside(&program) && outside(&dir))
}

#[derive(Default)]
struct Filters {
    /// The settings that a repository makes, with the program of a [`usual`] one.
    own: BTreeMap<String, Option<&'static str>>,
    /// Those of the system and the user, with their values.
    users: BTreeMap<String, String>,
    /// A repository names programs that Git LFS starts for each file, also the user's own.
    extended: bool,
}

impl Filters {
    /// A repository whose configuration Git cannot read starts no filter either, and the command
    /// these options are for says why.
    fn read(&mut self, path: &Path) -> io::Result<()> {
        self.ask(&|| command(path))
    }

    fn ask(&mut self, git: &dyn Fn() -> Command) -> io::Result<()> {
        let ask = |scope: &[&str]| {
            let mut git = git();
            git.args(["config", "--null"]).args(scope);
            let programs = r"^(filter|lfs)\..*\.(clean|smudge|process)$";
            git::output_within(git.args(["--get-regexp", programs]), LIMIT)
        };
        let mut said = ask(&["--show-scope"])?;
        // Git before 2.26 cannot say who set a filter, so none counts as the user's.
        let scoped = said.status.code() != Some(129);
        if !scoped {
            said = ask(&[])?;
        }
        self.add(&said.stdout, scoped)
    }

    /// Each setting is its scope, if `scoped`, and its name with the value on the next line.
    fn add(&mut self, listed: &[u8], scoped: bool) -> io::Result<()> {
        let listed = std::str::from_utf8(listed)
            .map_err(|_| invalid("A Git filter has a name or a command that is not UTF-8."))?;
        let mut fields = listed.split_terminator('\0');
        while let Some(scope) = if scoped { fields.next() } else { Some("") }
            && let Some(setting) = fields.next()
        {
            let (name, value) = setting.split_once('\n').unwrap_or((setting, ""));
            let users = matches!(scope, "system" | "global" | "command");
            if !name.starts_with("filter.") {
                self.extended |= !users && name.to_lowercase().starts_with("lfs.extension.");
            } else if users {
                self.users.insert(name.to_owned(), value.to_owned());
            } else {
                // Each value counts: a submodule can have another one.
                let program = usual(value);
                let same = self.own.entry(name.to_owned()).or_insert(program);
                *same = same.filter(|same| Some(*same) == program);
            }
        }
        Ok(())
    }

    /// `off` for what works in `path`, with the programs outside of `root`.
    fn off_outside(self, path: &Path, root: Option<PathBuf>) -> io::Result<Off> {
        let search = git::search_path(path).or_else(|| env::var_os("PATH"));
        let search = search.unwrap_or_default();
        self.off(|program| {
            let root = root.as_deref();
            root.is_some_and(|root| installed(program, &search, root))
        })
    }

    fn off(mut self, installed: impl Fn(&str) -> bool) -> io::Result<Off> {
        if self.extended {
            self.users.retain(|name, value| {
                let lfs = value.contains("lfs");
                if lfs {
                    self.own.insert(name.clone(), None);
                }
                !lfs
            });
        }
        let runs = |program: &str| !(self.extended && program == "git-lfs") && installed(program);
        let (mut options, mut off) = (BTreeMap::new(), BTreeSet::new());
        for (name, program) in &self.own {
            let Some((filter, part)) = name.rsplit_once('.') else {
                continue;
            };
            let value = match self.users.get(name) {
                Some(value) => value.as_str(),
                None if program.is_some_and(runs) => continue,
                None => "",
            };
            if name.contains('=') {
                return Err(invalid(format!(
                    "This repository sets up a Git filter that Ruca cannot turn off: {name}. Take it out of the repository's Git configuration, then refresh."
                )));
            }
            options.insert(name.clone(), value.to_owned());
            if value.is_empty() {
                // Git would fail for the lack of the program.
                options.insert(format!("{filter}.required"), "false".to_owned());
                // Nothing that compares files smudges them.
                if part != "smudge" {
                    off.extend(filter.strip_prefix("filter.").map(str::to_owned));
                }
            }
        }
        let hooks = ("core.hooksPath".to_owned(), "/dev/null".to_owned());
        let option = |(name, value)| ["-c".to_owned(), format!("{name}={value}")];
        Ok(Off {
            options: options
                .into_iter()
                .chain([hooks])
                .flat_map(option)
                .collect(),
            filters: off,
        })
    }
}

/// Git looks for changes in these too, with the configuration each has of its own.
fn submodules(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut git = command(path);
    // All of the repository, also from a folder inside it.
    git.args(["ls-files", "--stage", "-z", "--", ":/"]);
    let listed = git::output_within(&mut git, LIMIT)?.stdout;
    let name = |row: &[u8]| {
        let mut fields = row.strip_prefix(b"160000 ")?.splitn(2, |b| *b == b'\t');
        fields.nth(1).map(|name| path.join(git::git_path(name)))
    };
    let listed = listed.split(|b| *b == 0).filter_map(name);
    Ok(listed.filter(|sub| sub.join(".git").exists()).collect())
}

#[cfg(test)]
mod tests;
