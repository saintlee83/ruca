//! Read-only Git Graph queries. Resolve choices from local refs and keep
//! revision arguments separate from Git's path and option parsers.
use super::{command, current_head, file::valid_path, root};
use crate::{
    Changes,
    changes::{bounded_output, complete_patch, output_until},
    invalid,
    spelling::AS_NAMED,
};
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Current,
    Chosen(BTreeSet<String>),
}

/// How much of the list of branches and tags is shown.
const NAMES: usize = 256 * 1024;

/// The most commits a graph is listed with, and the most text that is read for them: in memory
/// they take a few times as much.
pub const MOST: usize = 10_000;
const TEXT: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct Page {
    pub rows: Vec<Row>,
    pub refs: Vec<Reference>,
    pub more: bool,
    pub truncated: bool,
    /// The scope it was read for, without the chosen names that are gone.
    pub scope: Scope,
    /// What was checked out.
    pub head: Head,
    /// Tells the branches, tags and checkout it was read from, for [`list_changed`].
    pub seen: Option<u64>,
}

/// What a worktree has checked out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Head {
    /// None where a commit is checked out without a branch.
    pub branch: Option<String>,
    /// None before the first commit.
    pub commit: Option<String>,
}

#[derive(Debug)]
pub struct Reference {
    pub name: String,
    pub id: String,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    /// Empty for a connector between two graph lanes.
    pub id: String,
    pub lanes: String,
    pub author: String,
    pub date: String,
    pub refs: String,
    pub subject: String,
    /// It has more than one parent.
    pub merge: bool,
}

#[derive(Debug)]
pub struct Details {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub email: String,
    pub date: String,
    pub refs: String,
    pub subject: String,
    pub message: String,
    pub message_truncated: bool,
    pub files: Vec<File>,
    pub files_truncated: bool,
}

#[derive(Debug)]
pub struct File {
    pub status: char,
    pub path: String,
    pub old_path: Option<String>,
}

pub fn valid_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn git(path: &Path) -> Command {
    let mut git = command(path);
    git.env("GIT_NO_REPLACE_OBJECTS", "1")
        .stderr(Stdio::null())
        .args(["--literal-pathspecs", "-c", "log.showSignature=false"]);
    git
}

fn complete_lines(output: &Changes) -> impl Iterator<Item = &str> {
    let text = if output.truncated {
        output
            .text
            .rsplit_once('\n')
            .map_or("", |(complete, _)| complete)
    } else {
        &output.text
    };
    text.lines()
}

/// A log line's commit, with what `git log --graph` drew before it.
fn commit(line: &str) -> Option<Row> {
    let mut fields = line.splitn(6, '\0');
    let lead = fields.next()?;
    let mut field = || fields.next().map(str::to_owned);
    let (parents, date, refs) = (field()?, field()?, field()?);
    let (author, subject) = (field()?, field()?);
    let id = lead.rsplit(' ').next().filter(|id| valid_id(id))?;
    Some(Row {
        id: id.to_owned(),
        lanes: lead[..lead.len() - id.len()].to_owned(),
        author,
        date,
        refs,
        subject,
        merge: parents.contains(' '),
    })
}

/// The latest commits of the checked-out branch, without lanes or names: drawing a graph
/// would read all of a large history first.
pub fn recent(worktree: &Path, limit: usize) -> io::Result<Vec<Row>> {
    let path = root(worktree)?;
    let Some(head) = current_head(&path)? else {
        return Ok(vec![]);
    };
    log(&path, limit, &[&head]).map(|(rows, _)| rows)
}

/// The latest commits of `range`, given by full IDs, and whether their text was cut off.
pub(super) fn log(path: &Path, limit: usize, range: &[&str]) -> io::Result<(Vec<Row>, bool)> {
    let mut log = git(path);
    log.args([
        "log",
        "--no-show-signature",
        "--no-color",
        "--no-notes",
        "--format=%H%x00%P%x00%aI%x00%x00%an%x00%s",
    ])
    .arg(format!("--max-count={limit}"))
    .args(range)
    .arg("--");
    let text = bounded_output(log)?;
    let rows = complete_lines(&text).filter_map(commit).collect();
    Ok((rows, text.truncated))
}

/// What `worktree` has checked out now.
pub fn head(worktree: &Path) -> io::Result<Head> {
    let commit = current_head(worktree)?;
    let branch = git(worktree)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .output()?;
    let branch = String::from_utf8_lossy(&branch.stdout);
    let branch = branch.trim_end().strip_prefix("refs/heads/");
    Ok(Head {
        branch: branch.map(str::to_owned),
        commit,
    })
}

/// The commits of `scope` as a graph. A chosen branch or tag that is gone drops out of it, and
/// with the last of them all are listed.
pub fn list(worktree: &Path, scope: &Scope, limit: usize) -> io::Result<Page> {
    list_changed(worktree, scope, limit, None, None).map(Option::unwrap_or_default)
}

/// [`list`], or None where the branches, the tags and the checkout are those that the last page
/// has `seen`. It fails once `stop` is set, and Git ends with it: in a large repository that goes
/// through all commits before it says anything.
///
/// Values passed to log are full object IDs from the live local ref list.
/// Never accept arbitrary revspecs from the filter.
pub fn list_changed(
    worktree: &Path,
    scope: &Scope,
    limit: usize,
    seen: Option<u64>,
    stop: Option<&AtomicBool>,
) -> io::Result<Option<Page>> {
    if !(1..=MOST).contains(&limit) {
        return Err(invalid(format!("Choose between 1 and {MOST} commits.")));
    }
    let path = root(worktree)?;
    let mut refs = git(&path);
    refs.args([
        "for-each-ref",
        "--sort=refname",
        "--format=%(refname)%00%(objectname)%00%(symref)%00%(*objectname)",
        "refs/heads/",
        "refs/remotes/",
        "refs/tags/",
    ]);
    // All of them count, or a list that is cut off would be read anew after each change of a file.
    let all = crate::git::checked(refs.stderr(Stdio::piped()).output()?)?;
    // The branches can be shown also where HEAD is broken.
    let head = head(&path).unwrap_or_default();
    let mut now = DefaultHasher::new();
    (&head, &all).hash(&mut now);
    let now = Some(now.finish());
    if now == seen {
        return Ok(None);
    }
    let names = Changes {
        text: String::from_utf8_lossy(&all[..all.len().min(NAMES)]).into_owned(),
        truncated: all.len() > NAMES,
    };
    let mut page = Page {
        truncated: names.truncated,
        head,
        seen: now,
        ..Default::default()
    };
    let (mut chosen, mut left) = (Vec::new(), BTreeSet::new());
    for line in complete_lines(&names) {
        let mut fields = line.split('\0');
        let (Some(name), Some(oid), Some("")) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        // Annotated tags decorate their target commit, not the tag object.
        let oid = fields
            .next()
            .filter(|peeled| valid_id(peeled))
            .unwrap_or(oid);
        if !valid_id(oid) || name.contains('\u{fffd}') {
            continue;
        }
        if matches!(scope, Scope::Chosen(wanted) if wanted.contains(name)) {
            chosen.push(oid);
            left.insert(name.to_owned());
        }
        page.refs.push(Reference {
            name: name.to_owned(),
            id: oid.to_owned(),
        });
    }
    let mut log = git(&path);
    log.args([
        "log",
        "--graph",
        "--date-order",
        "--no-show-signature",
        "--no-color",
        "--no-notes",
        "--format=%H%x00%P%x00%aI%x00%D%x00%an%x00%s",
    ])
    .arg(format!("--max-count={}", limit + 1));
    page.scope = match scope {
        // Of a list that was cut off nobody knows what is gone.
        Scope::Chosen(wanted)
            if wanted.is_empty()
                || wanted.len() > 128
                || names.truncated && left.len() < wanted.len() =>
        {
            return Err(invalid(
                "A chosen branch or tag is unavailable. Change the graph filter.",
            ));
        }
        Scope::Chosen(_) if left.is_empty() => Scope::All,
        Scope::Chosen(_) => Scope::Chosen(left),
        other => other.clone(),
    };
    match page.scope {
        Scope::All | Scope::Current => {
            if page.scope == Scope::All {
                log.args(["--branches", "--tags", "--remotes"]);
            }
            if page.head.commit.is_some() {
                log.arg("HEAD");
            } else if page.scope == Scope::Current || page.refs.is_empty() {
                return Ok(Some(page));
            }
        }
        Scope::Chosen(_) => {
            log.args(chosen);
        }
    }
    log.arg("--");
    let text = output_until(&mut log, TEXT, stop)?;
    page.truncated |= text.truncated;
    let mut count = 0;
    for line in complete_lines(&text) {
        if let Some(row) = commit(line) {
            if count == limit {
                page.more = true;
                break;
            }
            count += 1;
            page.rows.push(row);
        } else if !line.contains('\0') && line.is_ascii() {
            page.rows.push(Row {
                lanes: line.to_owned(),
                ..Default::default()
            });
        }
    }
    Ok(Some(page))
}

fn missing() -> io::Error {
    invalid("This commit is no longer available. Refresh the graph or select another commit.")
}

/// A commit without its files.
pub fn metadata(path: &Path, id: &str) -> io::Result<Details> {
    if !valid_id(id) {
        return Err(missing());
    }
    let mut show = git(path);
    show.args([
        "show",
        "--no-patch",
        "--no-show-signature",
        "--no-notes",
        "--no-color",
        "--format=format:%H%x00%P%x00%an%x00%ae%x00%aI%x00%D%x00%s%x00%B",
        id,
        "--",
    ]);
    let output = bounded_output(show).map_err(|_| missing())?;
    let mut fields = output.text.splitn(8, '\0');
    let mut field = || fields.next().ok_or_else(missing);
    let resolved = field()?;
    if !resolved.eq_ignore_ascii_case(id) {
        return Err(missing());
    }
    let parents = field()?
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if parents.iter().any(|id| !valid_id(id)) {
        return Err(missing());
    }
    Ok(Details {
        id: resolved.to_owned(),
        parents,
        author: field()?.to_owned(),
        email: field()?.to_owned(),
        date: field()?.to_owned(),
        refs: field()?.to_owned(),
        subject: field()?.to_owned(),
        message: field()?.trim_end_matches(['\n', '\r']).to_owned(),
        message_truncated: output.truncated,
        files: vec![],
        files_truncated: false,
    })
}

/// File summaries, whole-commit patches and file tabs must compare the same
/// two trees. A root commit is compared to the empty tree.
pub(super) fn diff(path: &Path, commit: &Details, options: &[&str]) -> Command {
    let mut git = git(path);
    git.args([
        "--no-literal-pathspecs",
        "-c",
        AS_NAMED,
        "diff-tree",
        "--root",
        "--no-commit-id",
        "-r",
        "--no-color",
        "--no-textconv",
        "--no-ext-diff",
        "--submodule=short",
        "--find-renames",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ])
    .args(options);
    if let Some(parent) = commit.parents.first() {
        git.arg(parent);
    }
    git.arg(&commit.id).arg("--");
    git
}

pub fn details(worktree: &Path, id: &str) -> io::Result<Details> {
    let path = root(worktree)?;
    let mut details = metadata(&path, id)?;
    let files = bounded_output(diff(&path, &details, &["--name-status", "-z"]))
        .map_err(|_| invalid("The commit's file list is unavailable locally."))?;
    details.files_truncated = files.truncated;
    let mut fields = files
        .text
        .rsplit_once('\0')
        .map_or("", |(complete, _)| complete)
        .split('\0');
    while let Some(status) = fields.next().and_then(|field| field.chars().next()) {
        let old = if matches!(status, 'R' | 'C') {
            fields.next()
        } else {
            None
        };
        let Some(path) = fields.next() else { break };
        if valid_path(path) && old.is_none_or(valid_path) {
            details.files.push(File {
                status,
                path: path.to_owned(),
                old_path: old.map(str::to_owned),
            });
        } else {
            details.files_truncated = true;
        }
    }
    Ok(details)
}

pub fn patch(worktree: &Path, id: &str) -> io::Result<Changes> {
    let path = root(worktree)?;
    complete_patch(diff(
        &path,
        &metadata(&path, id)?,
        &["--patch", "--full-index"],
    ))
    .map_err(|_| invalid("This commit's patch is unavailable locally."))
}

pub(super) fn file_patch(path: &Path, id: &str) -> io::Result<Command> {
    Ok(diff(
        path,
        &metadata(path, id)?,
        &["--raw", "--patch", "-z", "--full-index"],
    ))
}
