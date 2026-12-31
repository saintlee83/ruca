//! Separate Git checkouts from retained archive entries. A completed
//! archive has no Git administration directory or worktree to repair.
use super::*;
use crate::lineage::archive::Settled;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reservation {
    operation: Uuid,
    original: Checkout,
    pub(super) from: PathBuf,
    pub(super) to: PathBuf,
    parent: Option<FileId>,
}

pub(super) type Live = BTreeMap<PathBuf, Checkout>;

#[derive(Default)]
pub(super) struct Worktrees {
    pub(super) live: Live,
    pub(super) reserved: Vec<Reservation>,
    pub(super) former_default: Option<PathBuf>,
}

fn empty_slot(path: &Path) -> io::Result<FileId> {
    let parent = path.parent().ok_or_else(changed)?;
    if canonical_path(parent)? != parent
        || !path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
    {
        return Err(invalid(
            "An archived workspace path is occupied or redirected.",
        ));
    }
    FileId::from(index::scoped::root(parent)?.dir_metadata()?)
}

impl Worktrees {
    pub(super) fn read(
        store: &Store,
        c: &Catalog,
        project: &Project,
        to: &Path,
    ) -> io::Result<Self> {
        if project.kind != ProjectKind::Git {
            return Ok(Self::default());
        }
        let from = &project.path;
        let settings = c.repo_settings.get(from).ok_or_else(changed)?;
        let mut live = settings
            .location
            .as_ref()
            .ok_or_else(changed)?
            .linked
            .clone();
        let mut reserved = Vec::new();
        let old_root = store.retirement_root(project)?;
        if let Some(entries) = c.checkout_archives.get(from) {
            let primary = Checkout::read(to, to)?;
            for (path, record) in entries {
                match record.settled(&primary)? {
                    Settled::Restored(checkout) => {
                        // Restoration may just have finished, before a sidebar scan.
                        // Links verifies all three directories of the new checkout.
                        let moved = path.strip_prefix(from).map(|suffix| to.join(suffix));
                        if !moved
                            .as_deref()
                            .unwrap_or(path)
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_dir())
                        {
                            return Err(invalid(
                                "Check the restored worktree registration before reconnecting the project.",
                            ));
                        }
                        live.insert(path.clone(), checkout.clone());
                    }
                    Settled::Archived(operation, original) => {
                        // The last scan may still include the now absent checkout.
                        live.remove(path);
                        let parent = path.parent().ok_or_else(changed)?;
                        if parent != old_root && !settings.worktree_roots.contains(parent) {
                            return Err(invalid(
                                "Check the worktree folder for the retained archive.",
                            ));
                        }
                        let (destination, pin) = if let Ok(suffix) = path.strip_prefix(from) {
                            if suffix.as_os_str().is_empty()
                                || suffix.to_str().is_none()
                                || !suffix
                                    .components()
                                    .all(|c| matches!(c, std::path::Component::Normal(_)))
                            {
                                return Err(changed());
                            }
                            let next = to.join(suffix);
                            let pin = empty_slot(&next)?;
                            (next, Some(pin))
                        } else {
                            // Nothing outside the project moves with it.
                            if path.starts_with(to) || to.starts_with(path) {
                                return Err(changed());
                            }
                            (path.clone(), None)
                        };
                        reserved.push(Reservation {
                            operation,
                            original: original.clone(),
                            from: path.clone(),
                            to: destination,
                            parent: pin,
                        });
                    }
                }
            }
        }
        // Keep only a previously used default, and leave the new default
        // implicit so future worktrees use the new project basename.
        let used = live
            .keys()
            .chain(reserved.iter().map(|r| &r.from))
            .any(|p| p.parent() == Some(old_root.as_path()));
        let renamed = crate::git::folder_name(from) != crate::git::folder_name(to);
        Ok(Self {
            live,
            reserved,
            former_default: (used && renamed).then_some(old_root),
        })
    }

    pub(super) fn append_archives(&self, paths: &mut Vec<WorkspaceMove>) -> io::Result<()> {
        for r in &self.reserved {
            if let Some(parent) = &r.parent {
                if paths.iter().any(|m| m.to == r.to || m.from == r.from)
                    || self.live.contains_key(&r.to)
                {
                    return Err(changed());
                }
                paths.push(WorkspaceMove {
                    from: r.from.clone(),
                    to: r.to.clone(),
                    reserved_parent: Some(parent.clone()),
                });
            }
        }
        Ok(())
    }
}

impl WorkspaceMove {
    /// A present directory must still resolve exactly as reviewed. An
    /// archived slot must still be absent in the approved physical parent.
    pub fn check_destination(&self) -> io::Result<()> {
        let same = match &self.reserved_parent {
            Some(known) => empty_slot(&self.to)? == *known,
            None => self.to.canonicalize()? == self.to,
        };
        if same { Ok(()) } else { Err(changed()) }
    }
}
