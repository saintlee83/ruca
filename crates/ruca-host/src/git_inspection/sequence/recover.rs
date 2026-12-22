//! Abort one owner-approved operation, or step one owner-approved rebase, through Git itself.
//! The approval names the exact run. An abort also binds the index and every changed tracked file,
//! because it discards them. Git has no compare-and-swap for these files, so a Git process outside
//! Ruca can still act between the last check and Git's start.
use super::{
    Answer, BAD, CHANGED, DENIED, Fault, INVALID, Kind, LOCAL, Markers, Oid, Path, Pinned,
    Repository, Store, Value, json,
    markers::{BUSY, absent},
    oid,
};
use crate::{
    files::{self, IndexFiles, Snapshot},
    git_inspection::{
        LARGE, MAX_ROWS,
        branch_switch::{current, guard_paused, pointer},
        commit::{
            index_copy,
            policy::{Git, Policy},
        },
        head_id, index_edit, path,
        status::conflict_operation,
    },
    shares::Share,
};
use anyhow::{Result, ensure};
use cap_fs_ext::MetadataExt;
use cap_std::fs::Dir;
use git2::{AttrCheckFlags, AttrValue, Index, ObjectType, StatusOptions, Tree};
use ruca_workspace::{
    Project, ProjectKind, hook_inspection::source::refs, index::SequenceOperation,
};
use same_file::Handle;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Output,
    sync::Mutex,
    time::UNIX_EPOCH,
};

const FAILED: Fault = (
    "git_sequence_failed",
    "Git did not finish this step. Inspect the checkout locally before retrying.",
);
const UNRESOLVED: &str =
    "Resolve and stage every conflicted file, then continue the rebase from the same stop.";
/// Hooks Git can run for these commands, beyond the ones a commit can run.
const HOOKS: &[&str] = &["post-checkout", "post-rewrite", "post-merge"];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Abort(Kind),
    AbortRebase,
    ContinueRebase,
}

impl Action {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "abort-merge" => Self::Abort(Kind::Merge),
            "abort-cherry-pick" => Self::Abort(Kind::CherryPick),
            "abort-revert" => Self::Abort(Kind::Revert),
            "abort-rebase" => Self::AbortRebase,
            "continue-rebase" => Self::ContinueRebase,
            _ => return None,
        })
    }

    fn operation(self) -> SequenceOperation {
        match self {
            Self::Abort(Kind::Merge) => SequenceOperation::Merge,
            Self::Abort(Kind::CherryPick) => SequenceOperation::CherryPick,
            Self::Abort(Kind::Revert) => SequenceOperation::Revert,
            Self::AbortRebase | Self::ContinueRebase => SequenceOperation::Rebase,
        }
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    head: Option<String>,
    step: Option<String>,
    incarnation: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Params {
    worktree: String,
    operation: Option<String>,
    expected_run_identity: Option<String>,
    action: Option<String>,
    expected: Option<Stop>,
}

/// Everything an abort would discard.
#[derive(PartialEq)]
struct Work {
    index: Oid,
    files: BTreeMap<String, Option<(u32, Oid)>>,
}

#[derive(PartialEq)]
struct Paused {
    run: String,
    /// Nothing for a rebase step, which keeps the staged resolutions.
    work: Option<Work>,
}

pub(super) struct Entry {
    pub(super) pin: Pinned,
    project: Project,
    generation: String,
    protected: Vec<Handle>,
    git: Git,
    policy: Policy,
    action: Action,
    branch: String,
    head: Oid,
    source: Oid,
    paused: Paused,
    /// Where an abort by this approval left the branch, so that a lost reply can be asked again.
    aborted: Mutex<Option<Oid>>,
}

struct Rebase {
    dir: Dir,
    branch: String,
    onto: String,
    orig: Oid,
    step: String,
}

fn line(dir: &Dir, name: &str) -> Result<String, Fault> {
    refs::ref_file(dir, name, 4096)
        .map_err(|_| LOCAL)?
        .map(|s| s.trim_end().to_owned())
        .ok_or(CHANGED)
}

impl Rebase {
    fn read(repo: &Repository, admin: &Dir) -> Result<Self, Fault> {
        let Some(dir) = refs::subdir(admin, "rebase-merge").map_err(|_| LOCAL)? else {
            return Err(if absent(admin, "rebase-apply")? {
                CHANGED
            } else {
                LOCAL
            });
        };
        // An abort or a finished rebase would also apply the owner's stash.
        if !absent(&dir, "autostash")? {
            return Err(LOCAL);
        }
        if !repo.head_detached().map_err(|_| BAD)? {
            return Err(CHANGED);
        }
        Ok(Self {
            branch: line(&dir, "head-name")?
                .strip_prefix("refs/heads/")
                .ok_or(LOCAL)?
                .to_owned(),
            onto: line(&dir, "onto")?,
            orig: oid(repo, &line(&dir, "orig-head")?)?,
            step: line(&dir, "msgnum")?,
            dir,
        })
    }

    fn stop(&self, repo: &Repository, run: &str) -> Result<Stop, Fault> {
        Ok(Stop {
            head: Some(head_id(repo)?.ok_or(CHANGED)?.to_string()),
            step: Some(self.step.clone()),
            incarnation: Some(format!("{run}:{}:{}", self.onto, self.orig)),
        })
    }

    /// The commits still to pick. Any other instruction can run a command, open an editor or move
    /// another branch.
    fn remaining(&self, repo: &Repository) -> Result<Vec<Oid>, Fault> {
        for name in ["amend", "gpg_sign_opt", "strategy", "update-refs"] {
            if !absent(&self.dir, name)? {
                return Err(LOCAL);
            }
        }
        let read = |name| {
            refs::ref_file(&self.dir, name, 1024 * 1024)
                .map_err(|_| LOCAL)
                .map(Option::unwrap_or_default)
        };
        let pick = |line: &str| {
            let mut words = line.split_whitespace();
            if !matches!(words.next(), Some("pick" | "p")) {
                return Err(LOCAL);
            }
            oid(repo, words.next().ok_or(LOCAL)?).map_err(|_| LOCAL)
        };
        pick(read("done")?.lines().last().ok_or(LOCAL)?)?;
        read("git-rebase-todo")?
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .map(pick)
            .collect()
    }
}

/// Which paused run this is. Git writes this file once, when the operation stops or the rebase
/// starts, so a later run reads differently.
pub(in crate::git_inspection) fn run_identity(repo: &Repository, admin: &Dir) -> Option<String> {
    let rebase;
    let (dir, name, label) = match conflict_operation(repo) {
        "merge" => (admin, "MERGE_HEAD", "MERGE_HEAD"),
        "cherry-pick" => (admin, "CHERRY_PICK_HEAD", "CHERRY_PICK_HEAD"),
        "revert" => (admin, "REVERT_HEAD", "REVERT_HEAD"),
        "rebase" => {
            rebase = refs::subdir(admin, "rebase-merge").ok()??;
            (&rebase, "head-name", "rebase-merge")
        }
        _ => return None,
    };
    let meta = files::single_regular(dir, name, false)
        .ok()?
        .metadata()
        .ok()?;
    let modified = meta.modified().ok()?.into_std();
    let nanos = modified.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some(format!("{label}:{}:{nanos}", meta.ino()))
}

fn index_id(repo: &Repository, index: &Index) -> Result<Oid, Fault> {
    let mut rows = Vec::new();
    for e in index.iter() {
        // Sparse, assume-unchanged and intent-to-add entries hide working file states.
        if e.flags_extended != 0 || git2::IndexEntryFlag::from_bits_retain(e.flags).is_valid() {
            return Err(LOCAL);
        }
        rows.extend_from_slice(format!("{} {:o} {}\t", e.id, e.mode, e.flags >> 12).as_bytes());
        rows.extend_from_slice(&e.path);
        rows.push(0);
    }
    Oid::hash_object_ext(ObjectType::Blob, &rows, repo.object_format()).map_err(|_| BAD)
}

fn work(
    store: &Store,
    pin: &Pinned,
    protected: &[Handle],
    repo: &Repository,
    index: &Index,
) -> Result<Work, Fault> {
    let scope = IndexFiles::open(store, &pin.share, protected)?;
    let mut options = StatusOptions::new();
    options.include_untracked(false).include_ignored(false);
    let rows = repo.statuses(Some(&mut options)).map_err(|_| LOCAL)?;
    if rows.len() > 256 {
        return Err(LARGE);
    }
    let mut remaining = 32 * 1024 * 1024u64;
    let mut files = BTreeMap::new();
    for row in rows.iter() {
        let name = row.path().map_err(|_| LOCAL)?;
        let seen = scope
            .file(name)?
            .map(|file| {
                let meta = file.metadata().map_err(|_| CHANGED)?;
                if meta.len() > remaining.min(4 * 1024 * 1024) {
                    return Err(LARGE);
                }
                remaining -= meta.len();
                let mut bytes = Vec::new();
                let _: Snapshot =
                    files::snapshot_limit(&file.into_std(), &mut bytes, false, meta.len())
                        .map_err(|_| CHANGED)?;
                Ok((
                    index_edit::file_mode(repo, &meta, 0o100644)?,
                    Oid::hash_object_ext(ObjectType::Blob, &bytes, repo.object_format())
                        .map_err(|_| BAD)?,
                ))
            })
            .transpose()?;
        files.insert(name.to_owned(), seen);
    }
    scope.recheck(store)?;
    Ok(Work {
        index: index_id(repo, index)?,
        files,
    })
}

fn changed(
    repo: &Repository,
    from: &Tree<'_>,
    to: &Tree<'_>,
    paths: &mut BTreeSet<String>,
) -> Result<(), Fault> {
    let diff = repo
        .diff_tree_to_tree(Some(from), Some(to), None)
        .map_err(|_| LOCAL)?;
    if paths.len() + diff.deltas().len() > MAX_ROWS {
        return Err(LARGE);
    }
    for d in diff.deltas() {
        let file = d.new_file().path().or_else(|| d.old_file().path());
        paths.insert(file.and_then(Path::to_str).ok_or(LOCAL)?.to_owned());
    }
    Ok(())
}

/// Refuse paths whose checkout would run a filter, reset a submodule or replace a file that the
/// index does not track, which Git does silently when the file is ignored.
fn writable(
    pin: &Pinned,
    repo: &Repository,
    index: &Index,
    paths: &BTreeSet<String>,
) -> Result<(), Fault> {
    for name in paths {
        let relative = path(name)?;
        let leaf = name.rsplit('/').next().ok_or(INVALID)?;
        let mut entries = (0..4).filter_map(|stage| index.get_path(relative, stage));
        if leaf.eq_ignore_ascii_case(".gitattributes")
            || index_edit::custom_filter(repo, relative)?
            || entries.clone().any(|e| e.mode == 0o160000)
            || entries.next().is_none()
                && !matches!(
                    std::fs::symlink_metadata(pin.share.path.join(relative)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound
                )
        {
            return Err(LOCAL);
        }
    }
    Ok(())
}

/// A custom merge driver runs the owner's command.
fn built_in_merge(repo: &Repository, paths: &BTreeSet<String>) -> Result<(), Fault> {
    for name in paths {
        let driver = repo
            .get_attr_bytes(path(name)?, "merge", AttrCheckFlags::empty())
            .map_err(|_| BAD)?;
        match AttrValue::from_bytes(driver) {
            AttrValue::Unspecified | AttrValue::True | AttrValue::False => (),
            AttrValue::Bytes(b"text" | b"binary" | b"union")
            | AttrValue::String("text" | "binary" | "union") => (),
            _ => return Err(LOCAL),
        }
    }
    Ok(())
}

pub(super) fn apply(
    entries: &[Entry],
    store: &Store,
    method: &str,
    params: &Value,
) -> Option<Answer> {
    if !matches!(
        method,
        "git.abortMerge" | "git.abortRebase" | "git.sequencerAbort" | "git.continueRebase"
    ) {
        return None;
    }
    Some(run(entries, store, method, params))
}

fn run(entries: &[Entry], store: &Store, method: &str, params: &Value) -> Answer {
    let p: Params = serde_json::from_value(params.clone()).map_err(|_| INVALID)?;
    let action = match (method, p.operation.as_deref()) {
        ("git.abortMerge", None) => Action::Abort(Kind::Merge),
        ("git.sequencerAbort", Some("cherry-pick")) => Action::Abort(Kind::CherryPick),
        ("git.sequencerAbort", Some("revert")) => Action::Abort(Kind::Revert),
        ("git.abortRebase", None) => Action::AbortRebase,
        ("git.continueRebase", None) => Action::ContinueRebase,
        _ => return Err(INVALID),
    };
    let step = action == Action::ContinueRebase;
    if step && p.expected_run_identity.is_some()
        || !step && (p.action.is_some() || p.expected.is_some())
    {
        return Err(INVALID);
    }
    let inspect = match p.action.as_deref() {
        None | Some("continue") => false,
        Some("inspect") => true,
        _ => return Err(INVALID),
    };
    let entry = entries
        .iter()
        .find(|e| e.pin.share.matches(&p.worktree))
        .filter(|e| e.action == action)
        .ok_or(DENIED)?;
    // One recovery at a time. A second identical abort then reads the first one's result.
    let mut aborted = entry.aborted.lock().map_err(|_| BAD)?;
    let _registration = store
        .hold_repo_settings_grant(&entry.project, &entry.generation)
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    entry.guard(store)?;
    let _activity =
        ruca_workspace::index::activity::try_exclusive(store.profile_dir(), &entry.pin.share.path)
            .map_err(|_| BUSY)?;
    if step {
        entry.step(store, inspect, p.expected)
    } else {
        entry.abort(store, p.expected_run_identity, &mut aborted)
    }
}

impl Entry {
    /// `approval` is the branch, HEAD, action and source commit the owner named.
    pub(super) fn open(
        store: &Store,
        share: Share,
        credentials: &[Option<&Path>],
        action: Action,
        approval: &[String],
    ) -> Result<Self> {
        let project = store.get(&share.project)?;
        ensure!(
            project.kind == ProjectKind::Git,
            "Choose a registered Git worktree"
        );
        let protected = files::validate_edits(std::slice::from_ref(&share), store, credentials)?;
        let pin = Pinned::open(share)?;
        let capture = || -> Result<_, Fault> {
            let repo = pin.repository()?;
            let head = oid(&repo, &approval[1])?;
            let source = oid(&repo, &approval[3])?;
            let git = Git::open(&pin)?;
            let policy = git.commit_policy(&pin, &pin.common_dir()?, true, HOOKS)?;
            let paused = capture(
                store,
                &pin,
                &protected,
                action,
                (&approval[0], head, source),
            )?;
            if action == Action::ContinueRebase {
                Rebase::read(&repo, &pin.admin_dir()?)?.remaining(&repo)?;
            }
            Ok((head, source, git, policy, paused))
        };
        let (head, source, git, policy, paused) =
            capture().map_err(|(_, why)| anyhow::anyhow!("{why}"))?;
        let generation = store.grant_repo_settings(&project)?;
        Ok(Self {
            branch: approval[0].clone(),
            pin,
            project,
            generation,
            protected,
            git,
            policy,
            action,
            head,
            source,
            paused,
            aborted: Mutex::default(),
        })
    }

    fn guard(&self, store: &Store) -> Result<(), Fault> {
        guard_paused(
            store,
            &self.pin,
            &self.project,
            &self.generation,
            &self.protected,
        )
    }

    /// Last checks, then Git's own recovery command.
    // shortcut: no time limit, because killing Git midway leaves a half-written checkout; add a
    // cancel that waits for Git if a rebase ever holds a host worker too long.
    fn git(&self, store: &Store, admin: &Dir) -> Result<Output, Fault> {
        for name in ["index.lock", "HEAD.lock"] {
            if !absent(admin, name)? {
                return Err(BUSY);
            }
        }
        let common = self.pin.common_dir()?;
        if self.git.commit_policy(&self.pin, &common, true, HOOKS)? != self.policy {
            return Err(CHANGED);
        }
        self.guard(store)?;
        ruca_workspace::index::sequence_command(
            &self.pin.share.path,
            self.action.operation(),
            self.action != Action::ContinueRebase,
        )
        .and_then(|mut cmd| cmd.env("GIT_TERMINAL_PROMPT", "0").output())
        .map_err(|_| FAILED)
    }

    fn abort(&self, store: &Store, expected: Option<String>, aborted: &mut Option<Oid>) -> Answer {
        let repo = self.pin.repository()?;
        let admin = self.pin.admin_dir()?;
        if expected.is_some_and(|run| run != self.paused.run) {
            return Err(CHANGED);
        }
        let landed = |tip| -> Result<bool, Fault> {
            Ok(repo.state() == git2::RepositoryState::Clean
                && head_id(&repo)? == Some(tip)
                && current(&admin)? == self.branch)
        };
        if let Some(tip) = *aborted {
            return if landed(tip)? {
                Ok(json!({"ok":true}))
            } else {
                Err(CHANGED)
            };
        }
        let mut paths = BTreeSet::new();
        let tip = if self.action == Action::AbortRebase {
            let orig = Rebase::read(&repo, &admin)?.orig;
            let tree = |id| repo.find_commit(id).and_then(|c| c.tree()).map_err(|_| BAD);
            changed(&repo, &tree(self.head)?, &tree(orig)?, &mut paths)?;
            orig
        } else {
            self.head
        };
        paths.extend(
            self.paused
                .work
                .iter()
                .flat_map(|w| w.files.keys().cloned()),
        );
        writable(&self.pin, &repo, &index_copy(&repo, &admin)?, &paths)?;
        if capture(
            store,
            &self.pin,
            &self.protected,
            self.action,
            (&self.branch, self.head, self.source),
        )? != self.paused
        {
            return Err(CHANGED);
        }
        let output = self.git(store, &admin)?;
        if !output.status.success() || !landed(tip)? {
            return Err(FAILED);
        }
        *aborted = Some(tip);
        Ok(json!({"ok":true}))
    }

    fn step(&self, store: &Store, inspect: bool, expected: Option<Stop>) -> Answer {
        let repo = self.pin.repository()?;
        let admin = self.pin.admin_dir()?;
        let branch = &self.branch;
        // The approval covers every stop of this run and no other rebase.
        let read = || -> Result<Option<(Rebase, Stop)>, Fault> {
            if absent(&admin, "rebase-merge")? && absent(&admin, "rebase-apply")? {
                return Ok(None);
            }
            let rebase = Rebase::read(&repo, &admin)?;
            let run = run_identity(&repo, &admin).ok_or(CHANGED)?;
            if run != self.paused.run || rebase.branch != *branch {
                return Err(CHANGED);
            }
            let stop = rebase.stop(&repo, &run)?;
            Ok(Some((rebase, stop)))
        };
        let Some((rebase, stop)) = read()? else {
            return Ok(json!({"outcome":"not_rebasing"}));
        };
        let index = index_copy(&repo, &admin)?;
        let head = repo
            .head()
            .and_then(|h| h.peel_to_tree())
            .map_err(|_| BAD)?;
        if inspect {
            let staged = repo
                .diff_tree_to_index(Some(&head), Some(&index), None)
                .map_err(|_| BAD)?
                .deltas()
                .len()
                > 0;
            if read()?.is_none_or(|(_, now)| now != stop) {
                return Err(CHANGED);
            }
            return Ok(json!({
                "outcome": "inspected",
                "stop": stop,
                "branch": branch,
                "indexObservation": index_id(&repo, &index)?.to_string(),
                "hasStagedChanges": staged,
            }));
        }
        if expected.as_ref() != Some(&stop) {
            return Ok(json!({"outcome":"stale","stop":stop,"branch":branch}));
        }
        if index.has_conflicts() {
            return Ok(
                json!({"outcome":"failed","message":UNRESOLVED,"stop":stop,"branch":branch}),
            );
        }
        index_id(&repo, &index)?;
        // Finishing moves the branch, so nothing else may have moved it since the rebase began.
        let tip = format!("refs/heads/{branch}");
        if pointer(&repo, &self.pin.common_dir()?, &tip)? != rebase.orig {
            return Err(CHANGED);
        }
        let mut paths = BTreeSet::new();
        for id in rebase.remaining(&repo)? {
            let commit = repo.find_commit(id).map_err(|_| LOCAL)?;
            let parent = commit.parent(0).and_then(|p| p.tree()).map_err(|_| LOCAL)?;
            let tree = commit.tree().map_err(|_| LOCAL)?;
            changed(&repo, &parent, &tree, &mut paths)?;
        }
        writable(&self.pin, &repo, &index, &paths)?;
        built_in_merge(&repo, &paths)?;
        // The last step removes this folder, which Windows refuses while a handle to it is open.
        drop(rebase);
        let output = self.git(store, &admin)?;
        let text = [output.stdout, output.stderr].concat();
        let message: String = String::from_utf8_lossy(&text)
            .trim()
            .chars()
            .take(4096)
            .collect();
        let Some((_, now)) = read()? else {
            return Ok(if output.status.success() {
                json!({"outcome":"completed","branch":branch})
            } else {
                json!({"outcome":"failed","message":message,"branch":branch})
            });
        };
        let conflicted = now != stop && index_copy(&repo, &admin)?.has_conflicts();
        let outcome = if conflicted { "conflicted" } else { "failed" };
        Ok(json!({"outcome":outcome,"message":message,"stop":now,"branch":branch}))
    }
}

/// Read the paused run and what an abort would discard, if it is still the one the owner named.
fn capture(
    store: &Store,
    pin: &Pinned,
    protected: &[Handle],
    action: Action,
    (branch, head, source): (&str, Oid, Oid),
) -> Result<Paused, Fault> {
    let repo = pin.repository()?;
    let admin = pin.admin_dir()?;
    let (on, at) = match action {
        Action::Abort(kind) => (
            current(&admin)?,
            Markers::read(kind, &repo, &admin)?.source(&repo)?,
        ),
        Action::AbortRebase | Action::ContinueRebase => {
            let rebase = Rebase::read(&repo, &admin)?;
            // An abort puts the branch back to where the rebase began.
            let tip = pointer(
                &repo,
                &pin.common_dir()?,
                &format!("refs/heads/{}", rebase.branch),
            )?;
            if tip != rebase.orig {
                return Err(CHANGED);
            }
            (rebase.branch, oid(&repo, &line(&admin, "REBASE_HEAD")?)?)
        }
    };
    if on != branch || at != source || head_id(&repo)? != Some(head) {
        return Err(CHANGED);
    }
    Ok(Paused {
        run: run_identity(&repo, &admin).ok_or(CHANGED)?,
        work: (action != Action::ContinueRebase)
            .then(|| work(store, pin, protected, &repo, &index_copy(&repo, &admin)?))
            .transpose()?,
    })
}
