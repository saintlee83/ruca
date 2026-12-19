//! Discard only owner-selected, unchanged versions of ordinary working files.
//! Restore tracked contents from the index. Preserve every original in a
//! private same-volume journal. Never invoke git clean, hooks or filters.
mod journal;
use super::{
    Answer, BAD, DENIED, Fault, INVALID, Pinned,
    branch_create::{BranchWrites, dir_id, directory},
    branch_switch::{self, current, portable_component},
    head_id, index_edit,
    lockfile::GitLock,
    path,
};
use crate::files::{self, IndexFiles};
use anyhow::{Result, ensure};
use cap_std::fs::Dir;
use git2::{
    AttrCheckFlags, AttrValue, Index, ObjectType, Oid, Repository, RepositoryState, Status,
};
use ruca_workspace::Store;
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};
use uuid::Uuid;

const STALE: Fault = (
    "git_discard_changed",
    "Review the current working file, index and HEAD before discarding",
);
const UNSUPPORTED: Fault = (
    "git_discard_unsupported",
    "Choose an ordinary unfiltered file or review this path locally",
);
const BUSY: Fault = ("git_discard_busy", "Another Git operation is in progress");
const RECOVER: Fault = (
    "git_discard_recovery_required",
    "Review the original entries and manifest under git-discard-recovery",
);
const LIMIT: u64 = 4 * 1024 * 1024;
struct Before {
    file: Handle,
    bytes: files::Snapshot,
    mode: u32,
}
struct Selected {
    name: String,
    parent: Handle,
    indexed: Option<(Oid, u32)>,
    original: Option<Before>,
}
struct Checkout {
    head: Oid,
    branch: String,
    files: BTreeMap<String, Selected>,
    receipts: Mutex<Vec<(Vec<String>, Uuid)>>,
}
pub(crate) struct Grants {
    writes: BranchWrites,
    checkouts: BTreeMap<PathBuf, Checkout>,
    recovery: Option<Handle>,
}
fn unsupported() -> anyhow::Error {
    anyhow::anyhow!("Review the selected working file, checkout, content filters and index")
}
fn indexed(repo: &Repository, index: &Index, name: &str) -> Result<Option<(Oid, u32)>, Fault> {
    let path = path(name)?;
    index_edit::check_entries(index, name)?;
    if index.has_conflicts() || repo.state() != RepositoryState::Clean {
        return Err(UNSUPPORTED);
    }
    let Some(entry) = index.get_path(path, 0) else {
        if repo.is_path_ignored(path).map_err(|_| BAD)? {
            return Err(DENIED);
        }
        return Ok(None);
    };
    if entry.flags_extended != 0 || index_edit::custom_filter(repo, path)? {
        return Err(UNSUPPORTED);
    }
    // The private copy is an exact index blob. Decline all transformations
    // that could make its bytes different from a normal checkout.
    for attr in ["ident", "text", "eol", "crlf"] {
        let value = repo
            .get_attr_bytes(path, attr, AttrCheckFlags::empty())
            .map_err(|_| BAD)?;
        if !matches!(
            AttrValue::from_bytes(value),
            AttrValue::Unspecified | AttrValue::False
        ) {
            return Err(UNSUPPORTED);
        }
    }
    match repo.config().map_err(|_| BAD)?.get_string("core.autocrlf") {
        Ok(s) if s.eq_ignore_ascii_case("false") || s == "0" => (),
        Err(e) if e.code() == git2::ErrorCode::NotFound => (),
        _ => return Err(UNSUPPORTED),
    }
    let odb = repo.odb().map_err(|_| BAD)?;
    let (bytes, kind) = odb.read_header(entry.id).map_err(|_| BAD)?;
    if kind != ObjectType::Blob || bytes > LIMIT as usize {
        return Err(UNSUPPORTED);
    }
    Ok(Some((entry.id, entry.mode)))
}
fn named(parent: &Dir, leaf: &str) -> Result<Handle, Fault> {
    Handle::from_file(files::single_regular(parent, leaf, false)?.into_std()).map_err(|_| STALE)
}
impl Selected {
    fn capture(
        repo: &Repository,
        scope: &IndexFiles<'_>,
        name: &str,
        kind: &str,
    ) -> Result<Self, Fault> {
        let relative = path(name)?;
        let leaf = name.rsplit('/').next().ok_or(INVALID)?;
        for part in name.split('/') {
            portable_component(part)?;
        }
        if leaf.eq_ignore_ascii_case(".gitattributes") || leaf.eq_ignore_ascii_case(".gitignore") {
            return Err(UNSUPPORTED);
        }
        let parent = dir_id(&scope.parent(name)?)?;
        let index = repo.index().map_err(|_| BAD)?;
        let indexed = indexed(repo, &index, name)?;
        let file = scope.file(name)?;
        let status = repo.status_file(relative).map_err(|_| BAD)?;
        match (kind, indexed) {
            ("tracked", Some(_)) if status.intersects(Status::WT_MODIFIED | Status::WT_DELETED) => {
            }
            ("untracked", None) if file.is_some() && status == Status::WT_NEW => (),
            _ => return Err(UNSUPPORTED),
        }
        let original = file
            .map(|f| -> Result<Before, Fault> {
                let mode = index_edit::file_mode(repo, &f.metadata().map_err(|_| BAD)?, 0o100644)?;
                let file = Handle::from_file(f.into_std()).map_err(|_| BAD)?;
                let bytes = files::snapshot_limit(file.as_file(), io::sink(), false, LIMIT)
                    .map_err(|_| UNSUPPORTED)?;
                Ok(Before { file, bytes, mode })
            })
            .transpose()?;
        Ok(Self {
            name: name.into(),
            indexed,
            original,
            parent,
        })
    }
    fn leaf(&self) -> &str {
        self.name.rsplit('/').next().expect("validated path")
    }
    fn confirm(
        &self,
        scope: &IndexFiles<'_>,
        repo: &Repository,
        source: Option<&Handle>,
    ) -> Result<(), Fault> {
        let parent = scope.parent(&self.name)?;
        if dir_id(&parent)? != self.parent {
            return Err(STALE);
        }
        match (&self.original, source, scope.file(&self.name)?) {
            (None, None, None) => Ok(()),
            (Some(expected), Some(active), Some(file)) => {
                if expected.file != *active
                    || named(&parent, self.leaf())? != *active
                    || index_edit::file_mode(repo, &file.metadata().map_err(|_| STALE)?, 0o100644)?
                        != expected.mode
                {
                    return Err(STALE);
                }
                let seen = files::snapshot_limit(active.as_file(), io::sink(), false, LIMIT)
                    .map_err(|_| STALE)?;
                if !seen.same_bytes(&expected.bytes) {
                    return Err(STALE);
                }
                Ok(())
            }
            _ => Err(STALE),
        }
    }
}
impl Grants {
    pub(crate) fn open(
        store: &Store,
        values: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(3) && values.len() <= 48,
            "Select up to sixteen exact Git discard paths"
        );
        let roots = values
            .chunks_exact(3)
            .map(|r| PathBuf::from(&r[0]))
            .collect::<BTreeSet<_>>();
        let writes =
            BranchWrites::open(store, &roots.into_iter().collect::<Vec<_>>(), credentials)?;
        let mut checkouts = BTreeMap::new();
        for row in values.chunks_exact(3) {
            let (pin, _, _) = writes.get(store, &row[0]).map_err(|_| unsupported())?;
            let repo = pin.repository().map_err(|_| unsupported())?;
            let branch =
                current(&pin.admin_dir().map_err(|_| unsupported())?).map_err(|_| unsupported())?;
            let head = head_id(&repo)
                .map_err(|_| unsupported())?
                .ok_or_else(unsupported)?;
            let scope = IndexFiles::open(store, &pin.share, &writes.protected)
                .map_err(|_| unsupported())?;
            let selected =
                Selected::capture(&repo, &scope, &row[1], &row[2]).map_err(|_| unsupported())?;
            let entry = checkouts
                .entry(pin.share.path.clone())
                .or_insert_with(|| Checkout {
                    head,
                    branch: branch.clone(),
                    files: BTreeMap::new(),
                    receipts: Mutex::default(),
                });
            ensure!(
                entry.head == head && entry.branch == branch,
                "The selected Git checkout changed"
            );
            ensure!(
                !entry.files.values().any(|other| {
                    other.parent == selected.parent
                        && portable_component(other.leaf()).ok()
                            == portable_component(selected.leaf()).ok()
                }),
                "Repeated or aliased Git discard path"
            );
            entry.files.insert(selected.name.clone(), selected);
        }
        let recovery = (!checkouts.is_empty())
            .then(|| journal::pin(store))
            .transpose()?;
        Ok(Self {
            writes,
            checkouts,
            recovery,
        })
    }
    pub(crate) fn enabled(&self) -> bool {
        !self.checkouts.is_empty()
    }
    pub(crate) fn query(&self, store: &Store, method: &str, p: &Value) -> Answer {
        if !self.enabled() {
            return Err(DENIED);
        }
        if p.as_object().is_none_or(|m| m.len() != 2) {
            return Err(INVALID);
        }
        let (pin, project, epoch) = self
            .writes
            .get(store, p["worktree"].as_str().ok_or(INVALID)?)?;
        let grant = self.checkouts.get(&pin.share.path).ok_or(DENIED)?;
        let mut names = if method == "git.discard" {
            vec![p["filePath"].as_str().ok_or(INVALID)?.to_owned()]
        } else {
            let rows = p["filePaths"]
                .as_array()
                .filter(|r| (1..=16).contains(&r.len()))
                .ok_or(INVALID)?;
            rows.iter()
                .map(|v| v.as_str().map(str::to_owned).ok_or(INVALID))
                .collect::<Result<Vec<_>, _>>()?
        };
        names.sort();
        if names.windows(2).any(|w| w[0] == w[1]) {
            return Err(INVALID);
        }
        let selected = names
            .iter()
            .map(|n| grant.files.get(n).ok_or(DENIED))
            .collect::<Result<Vec<_>, _>>()?;
        let mut receipts = grant.receipts.try_lock().map_err(|_| BUSY)?;
        let _registration = store
            .hold_repo_settings_grant(project, epoch)
            .map_err(|_| DENIED)?
            .ok_or(DENIED)?;
        let guard = || branch_switch::guard(store, pin, project, epoch, &self.writes.protected);
        guard()?;
        let reply =
            |id: Uuid| json!({"ok":true,"files":names,"recoveryId":id,"indexChanged":false});
        for (done, id) in receipts.iter() {
            if *done == names {
                return Ok(reply(*id));
            }
            if done.iter().any(|n| names.contains(n)) {
                return Err(STALE);
            }
        }
        let _activity =
            ruca_workspace::index::activity::try_exclusive(store.profile_dir(), &pin.share.path)
                .map_err(|_| BUSY)?;
        let repo = pin.repository()?;
        let admin = pin.admin_dir()?;
        let common = pin.common_dir()?;
        let branch = format!("refs/heads/{}", grant.branch);
        let (parent, leaf) = branch.rsplit_once('/').ok_or(INVALID)?;
        let parts = parent.split('/').collect::<Vec<_>>();
        let branch_dir = directory(&common, &parts, true, &self.writes.protected)?;
        let tip = GitLock::acquire(&branch_dir, format!("{leaf}.lock"), BUSY)?;
        let head = GitLock::acquire(&admin, "HEAD.lock".into(), BUSY)?;
        let index = GitLock::acquire(&admin, "index.lock".into(), BUSY)?;
        let disk = named(&admin, "index")?;
        let before = files::snapshot_limit(disk.as_file(), io::sink(), false, 64 * 1024 * 1024)
            .map_err(|_| UNSUPPORTED)?;
        let scope = IndexFiles::open(store, &pin.share, &self.writes.protected)?;
        let stable = || {
            if ![&tip, &head, &index]
                .iter()
                .all(|l| l.owns_name().unwrap_or(false))
                || current(&admin)? != grant.branch
                || head_id(&pin.repository()?)? != Some(grant.head)
                || dir_id(&branch_dir)?
                    != dir_id(&directory(&common, &parts, false, &self.writes.protected)?)?
                || disk != named(&admin, "index")?
            {
                return Err(STALE);
            }
            scope.recheck(store)?;
            Ok(())
        };
        let check = || {
            guard()?;
            stable()?;
            if !files::snapshot_limit(disk.as_file(), io::sink(), false, 64 * 1024 * 1024)
                .map_err(|_| STALE)?
                .same_bytes(&before)
            {
                return Err(STALE);
            }
            let index = repo.index().map_err(|_| BAD)?;
            for item in &selected {
                if indexed(&repo, &index, &item.name)? != item.indexed {
                    return Err(STALE);
                }
            }
            Ok(())
        };
        check()?;
        let recovery = self.recovery.as_ref().ok_or(DENIED)?;
        let id = journal::restore(store, pin, &repo, &scope, &selected, recovery, check)?;
        let result = reply(id);
        receipts.push((names, id));
        Ok(result)
    }
}
