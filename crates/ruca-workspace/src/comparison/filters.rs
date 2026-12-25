//! Git gives a file of the working tree to a program before it compares it, when an attribute of
//! the file names a filter and a configuration says which program that is. The attributes come
//! with the repository, so only a filter that the user set up for all their repositories, as
//! `git lfs install` does, may start one.
use super::command;
use crate::{canonical_path, git, invalid};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

/// For questions that Git answers at once.
const LIMIT: Duration = Duration::from_secs(30);

/// The options for Git, before its command, that turn off the filters which the repository's own
/// configuration names, with `nested` also those of its submodules. One that the user has under
/// the same name stays as the user set it. A file that only the repository's filter could tell to
/// be unchanged then counts as changed.
pub fn off(path: &Path, nested: bool) -> io::Result<Vec<String>> {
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
    filters.options()
}

#[derive(Default)]
struct Filters {
    /// The settings that a repository makes.
    own: BTreeSet<String>,
    /// Those of the system and the user, with their values.
    users: BTreeMap<String, String>,
}

impl Filters {
    /// A repository whose configuration Git cannot read starts no filter either, and the command
    /// these options are for says why.
    fn read(&mut self, path: &Path) -> io::Result<()> {
        let ask = |scope: &[&str]| {
            let mut git = command(path);
            git.args(["config", "--null"]).args(scope);
            git::output_within(git.args(["--get-regexp", r"^filter\."]), LIMIT)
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
            if matches!(scope, "system" | "global" | "command") {
                self.users.insert(name.to_owned(), value.to_owned());
            } else {
                self.own.insert(name.to_owned());
            }
        }
        Ok(())
    }

    fn options(self) -> io::Result<Vec<String>> {
        let mut options = BTreeMap::new();
        for name in &self.own {
            let Some((filter, part)) = name.rsplit_once('.') else {
                continue;
            };
            let none = match part {
                "clean" | "smudge" | "process" => "",
                "required" => "false",
                _ => continue,
            };
            if name.contains('=') {
                return Err(invalid(format!(
                    "This repository sets up a Git filter that Ruca cannot turn off: {name}. Take it out of the repository's Git configuration, then refresh."
                )));
            }
            let value = self.users.get(name).map_or(none, String::as_str);
            options
                .entry(name.clone())
                .or_insert_with(|| value.to_owned());
            if value.is_empty() {
                // Git would fail for the lack of the program.
                options.insert(format!("{filter}.required"), "false".to_owned());
            }
        }
        let option = |(name, value)| ["-c".to_owned(), format!("{name}={value}")];
        Ok(options.into_iter().flat_map(option).collect())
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
