//! A recovery approves only paths affected by the selected source commit.
//! The RPC never updates the index or working files.
use super::{CHANGED, Fault, Kind, LOCAL, Oid, Pinned, Repository, Store};
use crate::{
    files::{self, IndexFiles},
    git_inspection::{LARGE, index_edit, path},
};
use git2::{Delta, Index, ObjectType};
use same_file::Handle;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) fn paths(
    repo: &Repository,
    kind: Kind,
    head: Oid,
    source: Oid,
    tree: Oid,
) -> Result<Vec<String>, Fault> {
    let before = repo
        .find_commit(head)
        .and_then(|c| c.tree())
        .map_err(|_| LOCAL)?;
    let after = repo.find_tree(tree).map_err(|_| LOCAL)?;
    let incoming = repo.find_commit(source).map_err(|_| LOCAL)?;
    let base = match kind {
        Kind::Merge => {
            let bases = repo.merge_bases(head, source).map_err(|_| LOCAL)?;
            if bases.len() != 1 || bases[0] == source {
                return Err(LOCAL);
            }
            repo.find_commit(bases[0]).map_err(|_| LOCAL)?
        }
        _ => {
            if incoming.parent_count() != 1 || before.id() == tree {
                return Err(LOCAL);
            }
            incoming.parent(0).map_err(|_| LOCAL)?
        }
    };
    let base = base.tree().map_err(|_| LOCAL)?;
    let tip = incoming.tree().map_err(|_| LOCAL)?;
    let changes = repo
        .diff_tree_to_tree(Some(&base), Some(&tip), None)
        .map_err(|_| LOCAL)?;
    let staged = repo
        .diff_tree_to_tree(Some(&before), Some(&after), None)
        .map_err(|_| LOCAL)?;
    if changes.deltas().len() > 256 || staged.deltas().len() > 256 {
        return Err(LARGE);
    }
    let mut allowed = BTreeSet::new();
    for d in changes.deltas() {
        let name = d
            .new_file()
            .path()
            .or_else(|| d.old_file().path())
            .and_then(Path::to_str)
            .ok_or(LOCAL)?;
        path(name)?;
        allowed.insert(name.to_owned());
    }
    for d in staged.deltas() {
        let name = d.new_file().path().and_then(Path::to_str).ok_or(LOCAL)?;
        // A deletion, rename or type change must be reviewed through local Git.
        if !matches!(d.status(), Delta::Added | Delta::Modified) || !allowed.contains(name) {
            return Err(LOCAL);
        }
    }
    Ok(allowed.into_iter().collect())
}

pub(super) type Files = BTreeMap<String, Option<Handle>>;
pub(super) fn inspect<'a>(
    store: &Store,
    pin: &Pinned,
    protected: &[Handle],
    repo: &Repository,
    index: &Index,
    names: impl IntoIterator<Item = &'a String>,
) -> Result<Files, Fault> {
    let mut versions = BTreeMap::new();
    let scope = IndexFiles::open(store, &pin.share, protected)?;
    let db = repo.odb().map_err(|_| LOCAL)?;
    let mut remaining = 32 * 1024 * 1024u64;
    for name in names {
        index_edit::check_entries(index, name)?;
        let file = scope.file(name)?;
        let Some(entry) = index.get_path(Path::new(name), 0) else {
            if file.is_some() {
                return Err(CHANGED);
            }
            versions.insert(name.clone(), None);
            continue;
        };
        let file = file.ok_or(CHANGED)?;
        let meta = file.metadata().map_err(|_| CHANGED)?;
        let len = meta.len();
        if len > remaining.min(4 * 1024 * 1024) {
            return Err(LARGE);
        }
        remaining -= len;
        if index_edit::file_mode(repo, &meta, entry.mode)? != entry.mode
            || db.read_header(entry.id).map_err(|_| LOCAL)? != (len as usize, ObjectType::Blob)
        {
            return Err(CHANGED);
        }
        // Compare raw bytes with the approved blob, without invoking any
        // working-tree conversions, configured filters or external tools.
        let mut bytes = Vec::new();
        let handle = Handle::from_file(file.into_std()).map_err(|_| CHANGED)?;
        files::snapshot_limit(handle.as_file(), &mut bytes, false, len).map_err(|_| CHANGED)?;
        if bytes.len() as u64 != len
            || Oid::hash_object_ext(ObjectType::Blob, &bytes, repo.object_format())
                .map_err(|_| LOCAL)?
                != entry.id
        {
            return Err(CHANGED);
        }
        versions.insert(name.clone(), Some(handle));
    }
    scope.recheck(store)?;
    Ok(versions)
}
