//! An owner can reconnect a project after moving the actual directory.
//! Observe a directory while it is still present. A name, remote URL, or
//! copied checkout alone is never proof that a new path belongs to it.

mod archives;
pub mod history;
mod links;
use crate::lineage::Checkout;
use crate::{
    Catalog, Project, ProjectKind, Store, canonical_path, folders, index, invalid, lineage::FileId,
};
use archives::{Live, Reservation, Worktrees};
use cap_fs_ext::DirExt;
use links::Links;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Directory {
    folder: FileId,
    git: Option<FileId>,
}

impl Directory {
    fn read(path: &Path, kind: ProjectKind) -> io::Result<Self> {
        let root = index::scoped::root(path)?;
        let folder = FileId::from(root.dir_metadata()?)?;
        let git = match kind {
            ProjectKind::Folder => {
                match root.symlink_metadata(".git") {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e),
                    Ok(_) => return Err(invalid("Choose the original plain folder.")),
                }
                None
            }
            ProjectKind::Git => {
                let dir = root.open_dir_nofollow(".git").map_err(|_| {
                    invalid("Choose the main checkout with its own .git directory.")
                })?;
                if !dir.symlink_metadata("HEAD")?.is_file() {
                    return Err(invalid("This checkout has no regular HEAD file."));
                }
                Some(FileId::from(dir.dir_metadata()?)?)
            }
        };
        Ok(Self { folder, git })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Location {
    directory: Directory,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    linked: BTreeMap<PathBuf, Checkout>,
    // The session store uses std::fs canonical paths, unlike the window
    // which omits a Windows verbatim prefix. The old path will be gone.
    recorded: PathBuf,
    generation: Uuid,
}

impl Location {
    pub(crate) fn capture(project: &Project) -> io::Result<Self> {
        let recorded = project.path.canonicalize()?;
        if crate::simplified_path(&recorded) != project.path || project.path.parent().is_none() {
            return Err(changed());
        }
        Ok(Self {
            directory: Directory::read(&project.path, project.kind)?,
            linked: BTreeMap::new(),
            recorded,
            generation: Uuid::new_v4(),
        })
    }
}

/// The registration and the two absolute locations the owner reviewed.
/// Applying it checks the current catalog and both filesystem paths again.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconnect {
    project: Project,
    destination: PathBuf,
    generation: Uuid,
    moved: Uuid,
    links: Links,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reserved: Vec<Reservation>,
}

/// One verified directory, in the canonical spelling used by chat history.
pub struct WorkspaceMove {
    pub from: PathBuf,
    pub to: PathBuf,
    reserved_parent: Option<FileId>,
}

impl WorkspaceMove {
    /// A workspace with a live destination directory.
    pub fn live(from: PathBuf, to: PathBuf) -> Self {
        Self {
            from,
            to,
            reserved_parent: None,
        }
    }

    pub fn old(&self) -> &Path {
        crate::simplified_path(&self.from)
    }

    pub fn new_path(&self) -> &Path {
        crate::simplified_path(&self.to)
    }
}

fn changed() -> io::Error {
    invalid("The project or its folder changed. Locate the original folder again.")
}

pub(crate) fn rekey<T>(map: &mut BTreeMap<PathBuf, T>, from: &Path, to: &Path) -> io::Result<()> {
    if map.contains_key(to) {
        return Err(invalid(
            "The selected folder already has project data. Nothing was replaced.",
        ));
    }
    if let Some(row) = map.remove(from) {
        map.insert(to.to_owned(), row);
    }
    Ok(())
}

impl Store {
    /// Called by the background project scan for registrations predating
    /// location tracking. Never replace the identity of the main folder.
    /// A linked checkout may have been recreated at the same path.
    pub fn remember_project_directory<'a>(
        &self,
        project: &Project,
        workspaces: impl Iterator<Item = &'a crate::Workspace>,
    ) -> io::Result<()> {
        let catalog = self.catalog()?;
        if !catalog.projects.contains(project) {
            return Err(changed());
        }
        let before = catalog
            .repo_settings
            .get(&project.path)
            .and_then(|s| s.location.as_ref());
        let paths: Vec<_> = workspaces
            .filter(|w| !w.is_main && project.kind == ProjectKind::Git)
            .map(|w| &w.path)
            .collect();
        if before.is_some_and(|saved| saved.linked.is_empty() && paths.is_empty()) {
            return Ok(());
        }
        let mut location = Location::capture(project)?;
        if before.is_some_and(|old| old.directory != location.directory) {
            return Err(changed());
        }
        for path in paths {
            // The sidebar also lists absent, physically archived checkouts.
            // A merely hidden checkout still has a Git directory to verify.
            if let Some(record) = catalog
                .checkout_archives
                .get(&project.path)
                .and_then(|entries| entries.get(path))
                && record.archived()?
            {
                continue;
            }
            let checkout = Checkout::read(&project.path, path)?;
            location.linked.insert(path.clone(), checkout);
        }
        if before.is_some_and(|old| old.linked == location.linked) {
            return Ok(());
        }
        // A different linked set also invalidates an older review.
        self.change_catalog_if(|c| {
            let current = c
                .repo_settings
                .get(&project.path)
                .and_then(|s| s.location.as_ref());
            if current.map(|s| s.generation) != before.map(|s| s.generation)
                || !c.projects.contains(project)
            {
                return Ok(((), false));
            }
            c.remember_directory(project, location);
            Ok(((), true))
        })
    }

    /// Offer a review instead of creating a second entry when the user
    /// selects the moved root through Add Project. Matching never transfers
    /// anything and the full checks still run before consent and at restart.
    pub fn previous_location(&self, path: &Path) -> io::Result<Option<Project>> {
        let path = canonical_path(path)?;
        let catalog = self.catalog()?;
        if catalog.projects.iter().any(|p| p.path == path) {
            return Ok(None);
        }
        let Ok(folder) = index::scoped::root(&path)
            .and_then(|dir| dir.dir_metadata())
            .and_then(FileId::from)
        else {
            return Ok(None);
        };
        Ok(catalog.projects.into_iter().find(|p| {
            catalog
                .repo_settings
                .get(&p.path)
                .and_then(|settings| settings.location.as_ref())
                .is_some_and(|saved| saved.directory.folder == folder)
        }))
    }

    /// Select an existing directory. No file in either checkout is changed.
    pub fn review_reconnect(&self, project: &Project, to: &Path) -> io::Result<Reconnect> {
        let mut catalog = self.catalog()?;
        let location = catalog.repo_settings.get(&project.path)
            .and_then(|s| s.location.as_ref())
            .ok_or_else(|| invalid("Ruca has no saved identity for this folder. Restore it to its old path and open the project there first."))?;
        if !to.is_absolute() || to.to_str().is_none() || to != canonical_path(to)? {
            return Err(invalid(
                "Choose the actual folder, without shortcuts or symbolic links.",
            ));
        }
        if Directory::read(to, project.kind)? != location.directory {
            return Err(invalid(
                "Choose the original folder on this drive. A copy or a clone has a different identity.",
            ));
        }
        let checkouts = Worktrees::read(self, &catalog, project, to)?;
        let links = if project.kind == ProjectKind::Git {
            Links::review(&project.path, to, &checkouts.live)?
        } else {
            Links::default()
        };
        let plan = Reconnect {
            project: project.clone(),
            destination: to.to_owned(),
            generation: location.generation,
            moved: Uuid::new_v4(),
            links,
            reserved: checkouts.reserved,
        };
        plan.prepare(self, &mut catalog)?;
        Ok(plan)
    }
}

impl Catalog {
    pub(crate) fn remember_directory(&mut self, project: &Project, location: Location) {
        self.repo_settings
            .entry(project.path.clone())
            .or_default()
            .location = Some(location);
    }

    fn move_registration(
        &mut self,
        i: usize,
        target: &Path,
        paths: &[WorkspaceMove],
        moved: Uuid,
        checkouts: &Worktrees,
    ) -> io::Result<()> {
        let project = &self.projects[i];
        let from = &project.path;
        if project.kind == ProjectKind::Folder {
            let id = self.folder_id(project);
            rekey(&mut self.folder_ids, from, target)?;
            self.folder_ids.insert(target.into(), id);
            rekey(&mut self.folder_removal_ids, from, target)?;
            self.folder_removal_ids
                .insert(target.into(), Uuid::new_v4().to_string());
            rekey(&mut self.folder_creations, from, target)?;
        }
        rekey(&mut self.repo_settings, from, target)?;
        let settings = self.repo_settings.get_mut(target).ok_or_else(changed)?;
        let location = settings.location.as_mut().ok_or_else(changed)?;
        location.recorded = paths[0].to.clone();
        location.generation = moved;
        location.linked.clone_from(&checkouts.live);
        if let Some(previous) = &checkouts.former_default {
            settings.worktree_roots.insert(previous.clone());
        }
        // An earlier grant is scoped to the original registration and path.
        settings.sharing_registration = None;
        let relocate_root = |path: &Path| {
            path.strip_prefix(from)
                .map_or_else(|_| path.to_owned(), |suffix| target.join(suffix))
        };
        if let Some(folder) = &mut settings.settings.worktree_folder {
            *folder = relocate_root(folder);
        }
        settings.worktree_roots = settings
            .worktree_roots
            .iter()
            .map(|path| relocate_root(path))
            .collect();
        for service in self.accounts.values_mut() {
            rekey(&mut service.repositories, from, target)?;
        }
        for pair in paths {
            let (old, new) = (pair.old(), pair.new_path());
            rekey(&mut location.linked, old, new)?;
            if let Some(rows) = self.metadata.get_mut(from) {
                rekey(rows, old, new)?;
                for row in rows.values_mut() {
                    if row.parent.as_deref() == Some(old) {
                        row.parent = Some(new.to_owned());
                    }
                }
            }
            if let Some(rows) = self.references.get_mut(from) {
                rekey(rows, old, new)?;
            }
            if let Some(rows) = self.archived.get_mut(from) {
                if rows.contains(new) {
                    return Err(changed());
                }
                if rows.remove(old) {
                    rows.insert(new.into());
                }
            }
            if let Some(records) = self.checkout_archives.get_mut(from) {
                rekey(records, old, new)?;
            }
            if let Some(records) = self.worktree_lineage.get_mut(from) {
                records.move_checkout(old, new)?;
            }
            if let Some((registered, workspace)) = &mut self.selected
                && registered == from
                && workspace == old
            {
                *workspace = new.into();
            }
        }
        rekey(&mut self.metadata, from, target)?;
        rekey(&mut self.references, from, target)?;
        rekey(&mut self.archived, from, target)?;
        rekey(&mut self.checkout_archives, from, target)?;
        rekey(&mut self.worktree_lineage, from, target)?;
        for group in self.groups.values_mut() {
            for path in &mut group.projects {
                if path == from {
                    *path = target.into();
                }
            }
        }
        if let Some((registered, _)) = &mut self.selected
            && registered == from
        {
            *registered = target.into();
        }
        self.projects[i].path = target.into();
        Ok(())
    }
}

impl Reconnect {
    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn destination(&self) -> &Path {
        &self.destination
    }

    /// Only these connection files can change outside the profile.
    pub fn connection_files(&self) -> Vec<PathBuf> {
        self.links.files()
    }

    pub fn linked(&self) -> Vec<(&Path, &Path)> {
        self.links.paths()
    }

    /// Retained paths inside this project. These entries have no live Git
    /// link and must not be offered as pointer repairs.
    pub fn archived_moves(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.reserved
            .iter()
            .filter(|r| r.from != r.to)
            .map(|r| (r.from.as_path(), r.to.as_path()))
    }

    fn prepare(&self, store: &Store, c: &mut Catalog) -> io::Result<(Vec<WorkspaceMove>, Live)> {
        let from = &self.project.path;
        let to = &self.destination;
        if from == to || to.to_str().is_none() || !to.is_absolute() || to != &canonical_path(to)? {
            return Err(changed());
        }
        let index = c
            .projects
            .iter()
            .position(|p| p == &self.project)
            .ok_or_else(changed)?;
        let location = c
            .repo_settings
            .get(from)
            .and_then(|s| s.location.as_ref())
            .filter(|l| {
                l.generation == self.generation && crate::simplified_path(&l.recorded) == from
            })
            .ok_or_else(changed)?;
        folders::check_move(store, c, index, from, to, &[])?;
        if Directory::read(to, self.project.kind)? != location.directory {
            return Err(invalid(
                "This is a different folder. Choose the original folder on the same drive, not a clone or a copy.",
            ));
        }
        let checkouts = Worktrees::read(store, c, &self.project, to)?;
        if checkouts.reserved != self.reserved {
            return Err(changed());
        }
        let mut paths = vec![WorkspaceMove::live(
            location.recorded.clone(),
            to.canonicalize()?,
        )];
        if self.project.kind == ProjectKind::Git {
            self.links.validate(from, to, &checkouts.live)?;
            if crate::git::root(to)?.as_deref() != Some(to) {
                return Err(changed());
            }
            self.links.check_roots(to)?;
            for (prior, current) in self.links.paths() {
                if prior == current {
                    continue;
                }
                let suffix = prior.strip_prefix(from).map_err(|_| changed())?;
                if suffix.as_os_str().is_empty()
                    || to.join(suffix) != current
                    || !checkouts.live.contains_key(prior)
                    || canonical_path(current)? != current
                {
                    return Err(changed());
                }
                paths.push(WorkspaceMove::live(
                    location.recorded.join(suffix),
                    current.canonicalize()?,
                ));
            }
            checkouts.append_archives(&mut paths)?;
        } else {
            if !self.links.paths().is_empty() {
                return Err(changed());
            }
            folders::relocation_directory(to)?;
        }
        c.move_registration(index, to, &paths, self.moved, &checkouts)?;
        Ok((paths, checkouts.live))
    }

    /// True only for this exact move, including when the app stopped just
    /// after the catalog swap but before clearing its in-progress request.
    pub fn completed(&self, store: &Store) -> io::Result<bool> {
        Ok(store
            .catalog()?
            .repo_settings
            .get(&self.destination)
            .and_then(|settings| settings.location.as_ref())
            .is_some_and(|l| l.generation == self.moved))
    }

    /// The original and replacement directories as the session database stores them.
    pub fn session_paths(&self, store: &Store) -> io::Result<Vec<WorkspaceMove>> {
        self.prepare(store, &mut store.catalog()?)
            .map(|(paths, _)| paths)
    }

    /// Publish the new catalog only after local history has followed the
    /// move. The callback repairs only the reviewed Git links after preparing
    /// the history transaction. Never enter the catalog from the callback.
    pub fn commit<T>(
        &self,
        store: &Store,
        history: impl FnOnce(&[WorkspaceMove], &dyn Fn() -> io::Result<()>) -> io::Result<T>,
    ) -> io::Result<T> {
        store
            .change_catalog(|c| {
                let from = &self.project.path;
                let to = self.destination();
                let (paths, known) = self.prepare(store, c)?;
                // Exclude concurrent Git writes in Ruca during the repair. No
                // paths are taken from a request until all checkout IDs match.
                let locks = if self.project.kind == ProjectKind::Git {
                    [from.as_path(), to]
                        .into_iter()
                        .chain(
                            self.links
                                .paths()
                                .into_iter()
                                .flat_map(|(from, to)| [from, to]),
                        )
                        .chain(self.archived_moves().flat_map(|(old, new)| [old, new]))
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .map(|path| {
                            index::activity::try_exclusive_recorded(store.profile_dir(), path)
                        })
                        .collect::<io::Result<Vec<_>>>()?
                } else {
                    Vec::new()
                };
                let location = c
                    .repo_settings
                    .get(to)
                    .and_then(|s| s.location.as_ref())
                    .ok_or_else(changed)?;
                let verify = || {
                    for pair in &paths {
                        pair.check_destination()?;
                    }
                    if !from
                        .symlink_metadata()
                        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                        || to.canonicalize()? != paths[0].to
                        || Directory::read(to, self.project.kind)? != location.directory
                    {
                        return Err(changed());
                    }
                    Ok(())
                };
                let repair = || {
                    verify()?;
                    if self.project.kind == ProjectKind::Git {
                        if crate::git::root(to)?.as_deref() != Some(to) {
                            return Err(changed());
                        }
                        self.links.check_roots(to)?;
                        self.links.repair(from, to, &known)?;
                        for (_, path) in self.links.paths() {
                            if crate::git::root(path)?.as_deref() != Some(path) {
                                return Err(changed());
                            }
                        }
                    }
                    verify()
                };
                let result = history(&paths, &repair)?;
                // The profile writes may have taken time.
                verify()?;
                if self.project.kind == ProjectKind::Git {
                    self.links.validate(from, to, &known)?;
                    if crate::git::root(to)?.as_deref() != Some(to) {
                        return Err(changed());
                    }
                    for (before, after) in self.links.paths() {
                        if Some(&Checkout::read(to, after)?) != known.get(before)
                            || crate::git::root(after)?.as_deref() != Some(after)
                        {
                            return Err(changed());
                        }
                    }
                }
                // Git probes can take time. Check the reserved paths once more
                // before publishing the new catalog.
                verify()?;
                // Keep the activity gates until the catalog swap is durable.
                Ok((result, locks))
            })
            .map(|(result, _locks)| result)
    }
}

#[cfg(test)]
mod tests;
