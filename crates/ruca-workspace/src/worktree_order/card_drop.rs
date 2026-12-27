//! The desktop can move between status groups and assign a manual
//! position in the same drop. Either the whole gesture commits or none does.
use super::{MAX_ROWS, plan};
use crate::{
    Project, ProjectKind, Store, Workspace, invalid,
    lineage::Checkout,
    workspace_meta::{Metadata, Patch},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, PartialEq)]
pub enum CardChange {
    Keep,
    Pin,
    Status(Option<String>),
}

pub struct CardPosition {
    pub project: Project,
    pub workspace: Workspace,
    pub previous: Metadata,
    pub change: CardChange,
    pub checkout: Option<Checkout>,
}

impl Store {
    /// Unlike the best-effort rank import, an interactive gesture cannot
    /// silently lose the source, its anchor or part of its visible subtree.
    pub fn commit_card_drop(
        &self,
        rows: &[CardPosition],
        ordered: bool,
    ) -> io::Result<Vec<Metadata>> {
        if rows.is_empty() || rows.len() > MAX_ROWS {
            return Err(invalid("Choose between 1 and 256 workspaces"));
        }
        // Not under the lock, which others wait for.
        let places: BTreeSet<_> = (rows.iter())
            .flat_map(|row| [&row.project.path, &row.workspace.path])
            .collect();
        for place in places {
            crate::reach::answers(place)?;
        }
        self.change_catalog_if(|catalog| {
            let stale = || invalid("The workspace list changed. Refresh and try the move again.");
            let mut seen = BTreeSet::new();
            let mut active: BTreeMap<&PathBuf, Vec<Workspace>> = BTreeMap::new();
            let mut updated = Vec::with_capacity(rows.len());
            for row in rows {
                let project = &row.project;
                let workspace = &row.workspace;
                let path = &workspace.path;
                if !seen.insert((&project.path, path))
                    || !catalog.projects.contains(project)
                    || !project.path.is_dir()
                    || !path.is_dir()
                {
                    return Err(stale());
                }
                let list = match active.entry(&project.path) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        e.insert(Self::partition_catalog_workspaces(catalog, project)?.0)
                    }
                };
                if !list.iter().any(|w| {
                    w.path == *path
                        && w.branch == workspace.branch
                        && w.is_main == workspace.is_main
                }) || row
                    .checkout
                    .as_ref()
                    .is_some_and(|id| Checkout::read(&project.path, path).as_ref().ok() != Some(id))
                {
                    return Err(stale());
                }
                let mut current = catalog
                    .metadata
                    .get(&project.path)
                    .and_then(|m| m.get(path))
                    .cloned()
                    .unwrap_or_default();
                let before = &row.previous;
                if current.parent != before.parent
                    || current.pinned != before.pinned
                    || current.status != before.status
                    || (ordered
                        && (current.order != before.order
                            || current.runtime_sort_order != before.runtime_sort_order))
                {
                    return Err(stale());
                }
                match &row.change {
                    CardChange::Keep => (),
                    CardChange::Pin => current.pinned = true,
                    CardChange::Status(id) => {
                        let patch = Patch {
                            status: Some(id.clone().unwrap_or_default()),
                            ..Default::default()
                        };
                        patch.validate()?;
                        patch.apply(&mut current);
                    }
                }
                updated.push(current);
            }
            if ordered {
                let old: Vec<_> = updated.iter().map(|m| m.runtime_sort_order).collect();
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_millis()
                    .try_into()
                    .map_err(io::Error::other)?;
                for (meta, rank) in updated.iter_mut().zip(plan(&old, now)) {
                    meta.runtime_sort_order = Some(rank);
                }
            }
            let mut changed = false;
            for (row, meta) in rows.iter().zip(&mut updated) {
                let entry = catalog
                    .metadata
                    .entry(row.project.path.clone())
                    .or_default()
                    .entry(row.workspace.path.clone())
                    .or_default();
                if *entry != *meta {
                    if row.project.kind == ProjectKind::Folder {
                        meta.folder.touch()?;
                    }
                    *entry = meta.clone();
                    changed = true;
                }
            }
            Ok((updated, changed))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn row(store: &Store, path: &Path) -> io::Result<CardPosition> {
        fs::create_dir(path)?;
        let project = store.add(path)?;
        let workspace = store.workspaces(&project, false)?.remove(0);
        let previous = store
            .project_metadata(&project)?
            .remove(&workspace.path)
            .unwrap_or_default();
        Ok(CardPosition {
            project,
            workspace,
            previous,
            change: CardChange::Keep,
            checkout: None,
        })
    }

    #[test]
    fn archived_or_invalid_last_target_never_leaves_partial_ranks_or_status() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        let mut rows = [
            row(&store, &root.path().join("first"))?,
            row(&store, &root.path().join("second"))?,
        ];
        rows[0].change = CardChange::Status(Some("in-review".into()));
        let project = rows[0].project.clone();
        let first = || {
            store
                .project_metadata(&project)
                .map(|mut m| m.remove(&project.path).unwrap_or_default())
        };
        store.set_archived(&rows[1].project, &rows[1].workspace.path, true)?;
        assert!(store.commit_card_drop(&rows, true).is_err());
        assert!(first()? == rows[0].previous);
        store.set_archived(&rows[1].project, &rows[1].workspace.path, false)?;
        rows[1].change = CardChange::Status(Some("bad\nstatus".into()));
        assert!(store.commit_card_drop(&rows, true).is_err());
        assert!(first()? == rows[0].previous);
        Ok(())
    }

    #[test]
    fn later_notes_survive_while_an_older_gesture_cannot_overwrite_new_order() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("state"));
        let mut rows = [
            row(&store, &root.path().join("first"))?,
            row(&store, &root.path().join("second"))?,
        ];
        rows[0].change = CardChange::Status(Some("completed".into()));
        store.save_workspace_notes(
            &rows[0].project,
            &rows[0].workspace,
            "",
            "later notes".into(),
        )?;
        let placed = store.commit_card_drop(&rows, true)?;
        assert_eq!(placed[0].comment, "later notes");
        assert_eq!(placed[0].status.as_deref(), Some("completed"));
        assert!(placed[0].runtime_sort_order > placed[1].runtime_sort_order);
        rows[0].previous.status = placed[0].status.clone();
        rows.reverse();
        assert!(store.commit_card_drop(&rows, true).is_err());
        let first = store.project_metadata(&rows[1].project)?;
        assert_eq!(
            first[&rows[1].workspace.path].runtime_sort_order,
            placed[0].runtime_sort_order
        );
        Ok(())
    }
}
