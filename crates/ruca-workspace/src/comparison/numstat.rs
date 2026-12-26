//! How many lines changed, by file and in all, with the lines of tests and generated files told
//! apart by Orca's rules, which look at the path alone.
use super::{Base, DIFF, command, comparison, current_head, file, filters, history, root};
use crate::{Changes, changes::bounded_bytes, invalid};
use regex_automata::meta::Regex;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read},
    path::Path,
    process::Command,
    sync::LazyLock,
    time::SystemTime,
};

/// A changed file of `git diff --numstat -z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File<'a> {
    pub path: &'a str,
    pub old: Option<&'a str>,
    /// Lines added and removed; none for a binary file.
    pub lines: Option<(u32, u32)>,
}

/// Every complete record. Git puts an empty file name and then both names for a rename.
pub(super) fn records(text: &str) -> Vec<File<'_>> {
    let Some((complete, _)) = text.rsplit_once('\0') else {
        return Vec::new();
    };
    let mut records = complete.split('\0');
    let mut files = Vec::new();
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            break;
        };
        let (old, path) = if path.is_empty() {
            let (Some(old), Some(new)) = (records.next(), records.next()) else {
                break;
            };
            (Some(old), new)
        } else {
            (None, path)
        };
        let lines = added.parse().ok().zip(deleted.parse().ok());
        files.push(File { path, old, lines });
    }
    files
}

/// The files a row can open.
pub fn files(text: &str) -> Vec<File<'_>> {
    let mut files = records(text);
    files.retain(|file| file::valid_path(file.path) && file.old.is_none_or(file::valid_path));
    files
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    pub added: u64,
    pub removed: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub files: usize,
    pub source: Lines,
    pub tests: Lines,
    pub generated: Lines,
}

impl Totals {
    fn of(files: &[File<'_>]) -> Self {
        let mut totals = Self::default();
        for file in files {
            let (added, removed) = file.lines.unwrap_or_default();
            totals.count(file.path, added.into(), removed.into());
        }
        totals
    }

    fn count(&mut self, path: &str, added: u64, removed: u64) {
        // A test's snapshot is generated: what is written again is churn wherever it lies.
        let kind = if is_generated(path) {
            &mut self.generated
        } else if is_test(path) {
            &mut self.tests
        } else {
            &mut self.source
        };
        kind.added += added;
        kind.removed += removed;
        self.files += 1;
    }

    pub fn all(&self) -> Lines {
        let kinds = [self.source, self.tests, self.generated];
        Lines {
            added: kinds.iter().map(|lines| lines.added).sum(),
            removed: kinds.iter().map(|lines| lines.removed).sum(),
        }
    }
}

/// Whether a file is usually written by a program.
pub fn is_generated(path: &str) -> bool {
    // build, target, out and bin are missing on purpose: they often hold written source.
    static GENERATED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:^|[/\\])(?:__generated__|__pycache__|\.next|\.nuxt|coverage|dist|generated|node_modules|vendor)[/\\]",
            r"|(?:^|[/\\])(?:bun\.lockb?|cargo\.lock|composer\.lock|flake\.lock|gemfile\.lock|go\.sum|gradle\.lockfile|mix\.lock|npm-shrinkwrap\.json|package-lock\.json|packages\.lock\.json|pipfile\.lock|pnpm-lock\.yaml|poetry\.lock|pubspec\.lock|uv\.lock|yarn\.lock)$",
            r"|(?:\.(?:generated|designer)\.[^./\\]+|[._](?:pb|pb2|pb2_grpc)\.(?:[^./\\]+\.)*[^./\\]+|[._]gen\.[^./\\]+|_generated\.[^./\\]+|\.(?:g|freezed)\.dart|\.min\.(?:js|css|mjs)|\.(?:js|css|mjs)\.map|\.snap)$",
        ))
        .unwrap()
    });
    GENERATED.is_match(path)
}

fn is_test(path: &str) -> bool {
    // The last kind tells case apart, or Contest.java and Latest.kt would be tests.
    static TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i:(?:^|[/\\])(?:__mocks__|__snapshots__|__tests__|cypress|e2e|spec|tests?|testdata)[/\\]",
            r"|(?:\.(?:test|spec)\.[^./\\]+|[-_](?:test|spec)s?\.[^./\\]+|(?:^|[/\\])test_[^./\\]*\.py|(?:^|[/\\])conftest\.py|(?:^|[/\\])tests\.py|\.snap)$)",
            r"|(?:Test|Tests|Spec)\.(?:java|kt|kts|scala|groovy|cs|swift|php|rb)$",
        ))
        .unwrap()
    });
    TEST.is_match(path)
}

/// What the working tree is compared with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Against {
    Head,
    /// The commit where the branch left its base.
    Base(Base),
}

/// The lines counted in untracked files, each good while its size and time stay the same.
#[derive(Default)]
pub struct Counted(HashMap<String, (u64, SystemTime, u64)>);

/// Everything that differs in the working tree, staged or not, with the `untracked` files.
/// Counted in one comparison, as a line can be changed in a commit, the index and the file.
/// None where the numbers would not be exact.
pub fn changed(
    worktree: &Path,
    against: &Against,
    untracked: &[String],
    counted: &mut Counted,
) -> io::Result<Option<Totals>> {
    let path = root(worktree)?;
    let from = match against {
        Against::Head => match current_head(&path)? {
            Some(head) => head,
            None => return Ok(None),
        },
        Against::Base(base) => comparison(&path, base)?.merge_base,
    };
    let filters = filters::off(&path, true)?;
    // A file that only the repository's own filter could tell to be unchanged would count.
    if !filters.filters.is_empty() {
        return Ok(None);
    }
    let mut git = command(&path);
    git.args(filters.options).args(DIFF);
    git.args(["--numstat", "-z", "--find-renames", &from, "--"]);
    let text = output(git)?;
    if text.truncated {
        return Ok(None);
    }
    let files = records(&text.text);
    let known: HashSet<&str> = untracked.iter().map(String::as_str).collect();
    // The untracked copy of a file the comparison lists as deleted would count twice.
    let twice = |file: &File<'_>| {
        known.contains(file.path) || file.old.is_some_and(|old| known.contains(old))
    };
    if files.iter().any(twice) {
        return Ok(None);
    }
    let mut totals = Totals::of(&files);
    counted.0.retain(|name, _| known.contains(name.as_str()));
    for name in untracked {
        // One that is gone by now has no lines.
        let lines = untracked_lines(&path, name, counted).unwrap_or(0);
        totals.count(name, lines, 0);
    }
    Ok(Some(totals))
}

fn untracked_lines(root: &Path, name: &str, counted: &mut Counted) -> io::Result<u64> {
    /// Larger files count no lines, as in Orca.
    const LIMIT: u64 = 2 * 1024 * 1024;
    let found = fs::symlink_metadata(root.join(name))?;
    if found.is_symlink() {
        return Ok(1);
    }
    let (size, time) = (found.len(), found.modified()?);
    if !found.is_file() || size > LIMIT {
        return Ok(0);
    }
    if let Some((_, _, lines)) = counted.0.get(name).filter(|c| (c.0, c.1) == (size, time)) {
        return Ok(*lines);
    }
    let mut bytes = vec![];
    file::regular(root, name)?
        .take(LIMIT)
        .read_to_end(&mut bytes)?;
    // Git looks this far for a zero byte too.
    let binary = bytes[..bytes.len().min(8000)].contains(&0);
    let lines = if binary {
        0
    } else {
        let ends = bytes.iter().filter(|byte| **byte == b'\n').count();
        let unended = bytes.last().is_some_and(|byte| *byte != b'\n');
        (ends + usize::from(unended)) as u64
    };
    counted.0.insert(name.to_owned(), (size, time, lines));
    Ok(lines)
}

/// The files of one commit, against its first parent or the empty tree.
pub struct Commit {
    /// The records for [`files`], cut off where a list gets too long to show.
    pub list: Changes,
    pub totals: Option<Totals>,
    /// A merge has several.
    pub parents: usize,
}

pub fn commit(worktree: &Path, id: &str) -> io::Result<Commit> {
    /// As much as other lists of files are read to.
    const LIST: usize = 256 * 1024;
    let path = root(worktree)?;
    let commit = history::metadata(&path, id)?;
    let mut list = output(history::diff(&path, &commit, &["--numstat", "-z"]))
        .map_err(|_| invalid("The commit's files are not on this computer."))?;
    let totals = (!list.truncated).then(|| Totals::of(&records(&list.text)));
    if list.text.len() > LIST {
        list.text.truncate(list.text.floor_char_boundary(LIST));
        list.truncated = true;
    }
    Ok(Commit {
        list,
        totals,
        parents: commit.parents.len(),
    })
}

fn output(mut git: Command) -> io::Result<Changes> {
    let (bytes, truncated) = bounded_bytes(&mut git, 4 * 1024 * 1024)?;
    Ok(Changes {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_of_renames_binary_files_and_a_cut_off_end_are_read() {
        let files = files(
            "11\t3\tsrc/a b/name\0-\t-\tasset.png\x000\t0\t\0previous\0current\x001\t2\t\0old\0new-incomplete",
        );
        let file = |path, old, lines| File { path, old, lines };
        assert_eq!(
            files,
            [
                file("src/a b/name", None, Some((11, 3))),
                file("asset.png", None, None),
                file("current", Some("previous"), Some((0, 0))),
            ]
        );
    }

    #[test]
    fn tests_and_generated_files_are_known_by_orca_s_rules() {
        for path in [
            "polls/tests.py",
            "a/tests/b.rs",
            "src/__tests__/x.ts",
            "Chip.test.tsx",
            "handler_test.go",
            "user_spec.rb",
            "test_views.py",
            "conftest.py",
            "src/ParserTest.java",
            "TESTDATA/one",
        ] {
            assert!(is_test(path) && !is_generated(path), "{path}");
        }
        for path in [
            "Cargo.lock",
            "web/package-lock.json",
            "dist/app.js",
            "api/service.pb.gw.go",
            "Form.Designer.cs",
            "mock_gen.go",
            "model.g.dart",
            "app.min.js",
            "app.js.map",
            "src/__snapshots__/x.snap",
            "vendor/lib.c",
        ] {
            assert!(is_generated(path), "{path}");
        }
        for path in [
            "contests.py",
            "specs/plan.md",
            "Contest.java",
            "Latest.kt",
            "src/main.rs",
            "target/notes.rs",
            "test_page.html",
            "my.lock",
        ] {
            assert!(!is_test(path) && !is_generated(path), "{path}");
        }
        // A snapshot under tests is generated.
        let mut totals = Totals::default();
        totals.count("tests/__snapshots__/x.snap", 5, 1);
        totals.count("tests/x.rs", 3, 0);
        totals.count("src/x.rs", 2, 2);
        let lines = |added, removed| Lines { added, removed };
        assert_eq!(
            (totals.generated, totals.tests, totals.source, totals.all()),
            (lines(5, 1), lines(3, 0), lines(2, 2), lines(10, 3))
        );
    }
}
