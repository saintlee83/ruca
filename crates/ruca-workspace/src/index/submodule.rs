//! Read an initialized submodule without fetching or initializing it.
use super::{check_oid, checkout, local_files::components, remote::lines};
use crate::comparison::{
    command,
    file::{Source, SubmoduleView, Target, valid_path},
    files_command,
};
use crate::{
    canonical_path, invalid,
    spelling::{self, AS_NAMED},
};
use serde::Serialize;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    #[serde(skip)]
    commits: Option<(String, String)>,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    added: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    removed: Option<u64>,
    status: &'static str,
    area: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflict_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflict_status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    conflict_status_source: Option<&'static str>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub entries: Vec<Entry>,
    conflict_operation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_status: Option<serde_json::Value>,
    did_hit_limit: bool,
    status_length: usize,
}
fn row(path: &str, code: u8, area: &'static str, old: Option<&str>) -> Entry {
    let status = match code {
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        b'?' => "untracked",
        _ => "modified",
    };
    Entry {
        commits: None,
        path: path.into(),
        added: None,
        removed: None,
        status,
        area,
        old_path: old.map(str::to_owned),
        conflict_kind: None,
        conflict_status: None,
        conflict_status_source: None,
    }
}
fn listing(path: &Path, args: &[&str]) -> io::Result<(String, bool)> {
    let mut cmd = match args.first() {
        Some(&"status") => files_command(path)?,
        _ => command(path),
    };
    cmd.arg("--literal-pathspecs").args(args);
    let out = crate::changes::bounded_output(cmd)?;
    if out.text.contains('\u{fffd}') {
        return Err(invalid("Submodule status contains non-UTF-8 names"));
    }
    let mut text = out.text;
    if out.truncated {
        // Never offer a path whose final record was cut in half.
        text.truncate(text.rfind('\0').map_or(0, |at| at + 1));
    }
    Ok((text, out.truncated))
}
fn admin(path: &Path, what: &str) -> io::Result<PathBuf> {
    canonical_path(&path.join(lines(path, &["rev-parse", what])?))
}
fn pointer(parent: &Path, p: &str, index: bool) -> io::Result<Option<String>> {
    let (listing, truncated) = if index {
        listing(
            parent,
            &["-c", AS_NAMED, "ls-files", "--stage", "-z", "--", p],
        )?
    } else {
        let Some(head) = crate::comparison::current_head(parent)? else {
            return Ok(None);
        };
        listing(parent, &["-c", AS_NAMED, "ls-tree", "-z", &head, "--", p])?
    };
    if truncated {
        return Err(invalid("Could not verify submodule ownership."));
    }
    for record in listing.split_terminator('\0') {
        let Some((entry, path)) = record.split_once('\t') else {
            continue;
        };
        let fields = entry.split_whitespace().collect::<Vec<_>>();
        if path == p && fields.len() == 3 && fields[0] == "160000" && (!index || fields[2] == "0") {
            let oid = fields[if index { 1 } else { 2 }];
            check_oid(oid)?;
            return Ok(Some(oid.into()));
        }
    }
    Ok(None)
}
pub fn status(worktree: &Path, relative: &Path, staged: bool) -> io::Result<Status> {
    load(worktree, relative, staged, false)
}

/// Identify parent rows without opening any nested repository.
pub fn tracked(worktree: &Path, paths: Vec<String>) -> io::Result<HashSet<String>> {
    let candidates: HashSet<_> = paths.into_iter().filter(|path| valid_path(path)).collect();
    let mut selected = HashSet::new();
    let mut read = |args: &[&str]| -> io::Result<()> {
        let mut git = checkout(worktree)?;
        git.env("GIT_OPTIONAL_LOCKS", "0")
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                AS_NAMED,
                "--literal-pathspecs",
                "ls-files",
                "--stage",
                "-z",
                "--",
            ])
            .args(args);
        let data = crate::changes::bounded_output(git)?;
        for record in data.text.split_inclusive('\0') {
            if let Some((meta, path)) = record
                .strip_suffix('\0')
                .and_then(|row| row.split_once('\t'))
                && meta.starts_with("160000 ")
                && meta.ends_with(" 0")
                && candidates.contains(path)
            {
                selected.insert(path.to_owned());
            }
        }
        Ok(())
    };
    // Keep literal argument batches small on Windows and avoid reading the
    // entire parent index for one changed path in a large checkout.
    let mut args = vec![];
    let mut bytes = 0;
    for path in &candidates {
        if !args.is_empty() && bytes + path.len() > 12_000 {
            read(&args)?;
            args.clear();
            bytes = 0;
        }
        bytes += path.len() + 3;
        args.push(path.as_str());
    }
    if !args.is_empty() {
        read(&args)?;
    }
    Ok(selected)
}

/// A desktop expansion includes individual untracked files. Only the
/// requested module is opened and its own nested gitlinks stay collapsed.
pub fn expanded_status(worktree: &Path, relative: &Path, staged: bool) -> io::Result<Status> {
    load(worktree, relative, staged, true)
}

struct Checkout {
    sub: PathBuf,
    own: PathBuf,
    cached: Option<String>,
    committed: Option<String>,
}

/// The editor and the submodule panel must validate the same gitlink and
/// metadata ownership before running any Git command inside it.
fn verified(worktree: &Path, relative: &Path) -> io::Result<Checkout> {
    checkout(worktree)?;
    let parts = components(relative)?;
    let named = spelling::in_index(worktree, &[relative])?.pop().flatten();
    let name = named.map_or_else(
        || parts.join("/"),
        |name| name.to_string_lossy().into_owned(),
    );
    let cached = pointer(worktree, &name, true)?;
    let committed = pointer(worktree, &name, false)?;
    if cached.is_none() && committed.is_none() {
        return Err(invalid("Choose a tracked submodule path"));
    }
    // Each component must be a real directory inside this worktree.
    use cap_fs_ext::DirExt;
    let mut root = cap_std::fs::Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    for part in &parts {
        root = root.open_dir_nofollow(part)?;
        if super::local_files::link(&root.dir_metadata()?) {
            return Err(invalid("Submodule path redirects outside its worktree"));
        }
    }
    let sub = canonical_path(&worktree.join(relative))?;
    checkout(&sub)?;
    let own = admin(&sub, "--git-dir")?;
    let common = admin(worktree, "--git-common-dir")?.join("modules");
    let parent = admin(worktree, "--git-dir")?.join("modules");
    if own != sub.join(".git") && !own.starts_with(common) && !own.starts_with(parent) {
        return Err(invalid(
            "Submodule metadata is outside the parent repository",
        ));
    }
    Ok(Checkout {
        sub,
        own,
        cached,
        committed,
    })
}

/// Find the owner of an editor path without following redirects or
/// mistaking an unrelated repository for a registered submodule.
pub(crate) fn editor_owner<'a>(
    worktree: &Path,
    name: &'a str,
) -> io::Result<Option<(PathBuf, String, &'a str)>> {
    let mut dir = cap_std::fs::Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
    let mut owner = None;
    let mut start = 0;
    for (end, _) in name.match_indices('/') {
        dir = super::local_files::real_dir(&dir, &name[start..end])?;
        start = end + 1;
        if super::local_files::child_root(&dir)? {
            if owner.is_some() {
                return Err(invalid("Open the nested submodule in its own workspace."));
            }
            let child = verified(worktree, Path::new(&name[..end]))?;
            let id = child
                .cached
                .or(child.committed)
                .ok_or_else(|| invalid("Missing submodule pointer."))?;
            owner = Some((child.sub, id, &name[start..]));
        }
    }
    Ok(owner)
}

fn load(worktree: &Path, relative: &Path, staged: bool, expanded: bool) -> io::Result<Status> {
    let Checkout {
        sub,
        own,
        cached,
        committed,
    } = verified(worktree, relative)?;
    let head = lines(&sub, &["rev-parse", "--verify", "HEAD^{commit}"]).ok();
    let (from, to) = if staged {
        (committed, cached)
    } else {
        (cached.or(committed), head.clone())
    };
    let mut entries = Vec::new();
    let mut truncated = false;
    if let (Some(a), Some(b)) = (from, to)
        && a != b
    {
        let (list, cut) = listing(
            &sub,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--find-copies",
                "--name-status",
                "-z",
                &a,
                &b,
                "--",
            ],
        )?;
        truncated |= cut;
        let mut fields = list.split_terminator('\0');
        while let Some(code) = fields.next().and_then(|s| s.as_bytes().first().copied()) {
            let Some(first) = fields.next() else { break };
            let (path, old) = if matches!(code, b'R' | b'C') {
                let Some(second) = fields.next() else { break };
                (second, Some(first))
            } else {
                (first, None)
            };
            let mut entry = row(path, code, "unstaged", old);
            if expanded {
                entry.commits = Some((a.clone(), b.clone()));
            }
            entries.push(entry);
        }
        let (stats, cut) = listing(
            &sub,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--find-renames",
                "--find-copies",
                "--numstat",
                "-z",
                &a,
                &b,
                "--",
            ],
        )?;
        truncated |= cut;
        let mut fields = stats.split_terminator('\0');
        let mut by_path = entries
            .iter_mut()
            .map(|r| (r.path.clone(), r))
            .collect::<std::collections::HashMap<_, _>>();
        while let Some(record) = fields.next() {
            let mut parts = record.splitn(3, '\t');
            let (Some(add), Some(remove), Some(mut name)) =
                (parts.next(), parts.next(), parts.next())
            else {
                break;
            };
            if name.is_empty() {
                let (Some(_old), Some(new)) = (fields.next(), fields.next()) else {
                    break;
                };
                name = new;
            }
            if let (Some(entry), Ok(a), Ok(d)) =
                (by_path.get_mut(name), add.parse(), remove.parse())
            {
                entry.added = Some(a);
                entry.removed = Some(d);
            }
        }
    }
    if !staged {
        let range = entries
            .iter()
            .map(|r| r.path.clone())
            .collect::<HashSet<_>>();
        let (list, cut) = listing(
            &sub,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                if expanded {
                    "--untracked-files=all"
                } else {
                    "--untracked-files=normal"
                },
                "--renames",
                "--ignore-submodules=all",
            ],
        )?;
        truncated |= cut;
        let mut fields = list.split_terminator('\0');
        while let Some(record) = fields.next() {
            let bytes = record.as_bytes();
            if bytes.len() < 4 || bytes[2] != b' ' {
                continue;
            }
            let (x, y) = (bytes[0], bytes[1]);
            let path = &record[3..];
            let old = if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
                fields.next()
            } else {
                None
            };
            // Nested comparisons carry distinct sources. A file can differ
            // between commits and also have its own staged and working edits.
            if !expanded && range.contains(path) {
                continue;
            }
            let conflict = match (x, y) {
                (b'D', b'D') => Some("both_deleted"),
                (b'A', b'U') => Some("added_by_us"),
                (b'U', b'D') => Some("deleted_by_them"),
                (b'U', b'A') => Some("added_by_them"),
                (b'D', b'U') => Some("deleted_by_us"),
                (b'A', b'A') => Some("both_added"),
                (b'U', b'U') => Some("both_modified"),
                _ => None,
            };
            if let Some(kind) = conflict {
                let mut r = row(path, b'M', "unstaged", None);
                r.conflict_kind = Some(kind);
                r.conflict_status = Some("unresolved");
                r.conflict_status_source = Some("git");
                entries.push(r);
            } else if x == b'?' {
                entries.push(row(path, x, "untracked", None));
            } else {
                if x != b' ' {
                    entries.push(row(
                        path,
                        x,
                        "staged",
                        old.filter(|_| matches!(x, b'R' | b'C')),
                    ));
                }
                if y != b' ' {
                    // RM is an index rename followed by a working edit at
                    // the new path. Each side owns its own raw comparison.
                    entries.push(row(
                        path,
                        y,
                        "unstaged",
                        old.filter(|_| matches!(y, b'R' | b'C')),
                    ));
                }
            }
        }
    }
    let operation = if staged {
        "unknown"
    } else if own.join("MERGE_HEAD").exists() {
        "merge"
    } else if own.join("rebase-apply/applying").exists() {
        // A `git am`, for which the paired app has no name.
        "unknown"
    } else if own.join("rebase-merge").exists() || own.join("rebase-apply").exists() {
        "rebase"
    } else if own.join("CHERRY_PICK_HEAD").exists() {
        "cherry-pick"
    } else if own.join("REVERT_HEAD").exists() {
        "revert"
    } else {
        "unknown"
    };
    let count = entries.len() + usize::from(truncated);
    truncated |= entries.len() > 2000;
    entries.truncate(2000);
    let (head, branch, upstream_status) = if staged {
        (None, None, None)
    } else {
        let branch = lines(&sub, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok();
        let upstream = lines(
            &sub,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
        )
        .ok();
        let status = match (head.as_deref(), upstream) {
            (Some(head), Some(name)) => {
                let counts = lines(
                    &sub,
                    &[
                        "rev-list",
                        "--left-right",
                        "--count",
                        &format!("{head}...@{{upstream}}"),
                        "--",
                    ],
                )?;
                let (a, b) = counts
                    .split_once('\t')
                    .ok_or_else(|| invalid("Invalid upstream counts"))?;
                serde_json::json!({"hasUpstream":true,"upstreamName":name,"ahead":a.parse::<u64>().map_err(|_| invalid("Invalid upstream count"))?,"behind":b.parse::<u64>().map_err(|_| invalid("Invalid upstream count"))?})
            }
            _ => serde_json::json!({"hasUpstream":false,"ahead":0,"behind":0}),
        };
        (head, branch, Some(status))
    };
    Ok(Status {
        head,
        branch,
        upstream_status,
        entries,
        conflict_operation: operation,
        did_hit_limit: truncated,
        status_length: count,
    })
}
impl Entry {
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn status(&self) -> &str {
        if self.conflict_kind.is_some() {
            "conflicted"
        } else {
            self.status
        }
    }

    pub fn comparison(&self, module: &str, staged: bool) -> Option<Target> {
        if self.conflict_kind.is_some() {
            return None;
        }
        let view = if let Some((from, to)) = &self.commits {
            SubmoduleView::Commits {
                from: from.clone(),
                to: to.clone(),
            }
        } else {
            match self.area {
                "untracked" => SubmoduleView::Untracked,
                "staged" => SubmoduleView::Index,
                _ => SubmoduleView::Working,
            }
        };
        let target = Target {
            path: format!("{module}/{}", self.path),
            old_path: self.old_path.as_ref().map(|old| format!("{module}/{old}")),
            source: Source::Submodule {
                root: module.to_owned(),
                staged,
                view,
            },
        };
        target.valid().then_some(target)
    }
}

impl Status {
    pub fn truncated(&self) -> bool {
        self.did_hit_limit
    }
}
