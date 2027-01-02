//! The places that can still own local history. A chat path never authorizes
//! opening a directory. Visit only registered roots and Ruca's own worktree
//! folders, and never run Git or repair a missing registration during a read.
use super::{Catalog, Checkout, Directory, Project, ProjectKind, Store, changed};
use crate::{
    catalog_recovery, index::scoped::root, lineage::FileId, repo_hooks::read_single_config,
    spelling,
};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    Registered,
    Archived,
    Reserved,
}

#[derive(Default, PartialEq, Eq)]
pub struct Places {
    claims: BTreeMap<String, Claim>,
    parents: BTreeMap<PathBuf, (FileId, u128)>,
    complete: bool,
}

fn absent(dir: &Dir, name: &str) -> bool {
    dir.symlink_metadata(name)
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn local(path: &Path) -> bool {
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return false;
    }
    path.is_absolute()
        && path.to_str().is_some()
        && !path.components().any(|part| part == Component::ParentDir)
}

fn child(dir: &Dir, name: &str) -> io::Result<Option<Dir>> {
    if absent(dir, name) {
        return Ok(None);
    }
    Ok(Some(dir.open_dir_nofollow(name)?))
}

impl Places {
    pub fn claim(&self, path: &Path) -> Option<Claim> {
        let key = spelling::key(path);
        if let Some(claim) = self.claims.get(&key) {
            return Some(*claim);
        }
        // A still-listed child also reserves the first missing folder.
        let prefix = format!("{key}/");
        self.claims
            .range(prefix.clone()..)
            .next()
            .filter(|(name, _)| name.starts_with(&prefix))
            .map(|_| Claim::Reserved)
    }

    /// Only an absent direct child of a verified, pre-existing private
    /// worktree parent. A custom mount or a former project path is ambiguous.
    /// Return only the two names relative to the profile's worktrees folder.
    pub fn missing_child(&self, path: &Path, first_ms: u64) -> Option<PathBuf> {
        if !self.complete || self.claim(path).is_some() {
            return None;
        }
        let parent = path.parent()?;
        let (id, born) = self.parents.get(parent)?;
        let name = path.file_name()?.to_str()?;
        let repo = parent.file_name()?.to_str()?;
        if *born > first_ms as u128
            || path != parent.join(name)
            || [repo, name].iter().any(|part| {
                part.len() > 255
                    || part.starts_with('.')
                    || part.contains([':', '\\'])
                    || part.chars().any(|c| {
                        c.is_control()
                            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
                    })
            })
        {
            return None;
        }
        let dir = root(parent).ok()?;
        if &FileId::from(dir.dir_metadata().ok()?).ok()? != id || !absent(&dir, name) {
            return None;
        }
        Some(Path::new(repo).join(name))
    }

    /// The checkout backpointers in a primary .git directory include locked
    /// and prunable worktrees. Keep their names even when no checkout exists.
    /// Never follow an arbitrary path supplied by a repository.
    fn registrations(
        &mut self,
        project: &Project,
        known: &BTreeMap<PathBuf, Checkout>,
        parent: &Path,
        left: &mut usize,
    ) -> io::Result<()> {
        let git = root(&project.path)?.open_dir_nofollow(".git")?;
        let Some(worktrees) = child(&git, "worktrees")? else {
            return Ok(());
        };
        for entry in worktrees.entries()? {
            *left = left.checked_sub(1).ok_or_else(changed)?;
            let admin = worktrees.open_dir_nofollow(entry?.file_name())?;
            let link = read_single_config(&admin, "gitdir", 8192)?.ok_or_else(changed)?;
            let pointer = Path::new(link.trim_end_matches(['\r', '\n']));
            let path = pointer.parent().ok_or_else(changed)?;
            if !local(path) || pointer.file_name().is_none_or(|name| name != ".git") {
                return Err(changed());
            }
            let mut claim = Claim::Reserved;
            // The saved links attest the last owner scan. They outlive
            // removal, so only a current Git entry can register a name.
            if !known.contains_key(path) && path.parent() != Some(parent) {
                self.complete = false;
            } else if let Ok(current) = Checkout::read(&project.path, path) {
                if known.get(path).is_none_or(|old| old == &current) {
                    claim = Claim::Registered;
                } else {
                    self.complete = false;
                }
            }
            self.claims.entry(spelling::key(path)).or_insert(claim);
        }
        Ok(())
    }

    fn project(
        &mut self,
        store: &Store,
        catalog: &Catalog,
        project: &Project,
        left: &mut usize,
        visit: &mut impl FnMut(&Path, &File) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = &project.path;
        let saved = catalog
            .repo_settings
            .get(path)
            .and_then(|s| s.location.as_ref())
            .ok_or_else(changed)?;
        if !local(path) || Directory::read(path, project.kind)? != saved.directory {
            return Err(changed());
        }
        visit(path, &root(path)?.into_std_file())?;
        if project.kind != ProjectKind::Git {
            return Ok(());
        }
        for link in saved.linked.keys() {
            *left = left.checked_sub(1).ok_or_else(changed)?;
            if !local(link) {
                return Err(changed());
            }
            match root(link) {
                Ok(dir) => visit(link, &dir.into_std_file())?,
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        let parent = store.retirement_root(project)?;
        self.registrations(project, &saved.linked, &parent, left)?;
        let dir = match root(&parent) {
            Ok(dir) => dir,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let meta = dir.dir_metadata()?;
        let born = meta
            .created()?
            .into_std()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis();
        if self
            .parents
            .insert(parent.clone(), (FileId::from(meta)?, born))
            .is_some()
        {
            return Err(changed());
        }
        visit(&parent, &dir.try_clone()?.into_std_file())?;
        // Even a rename outside Git inside the managed parent can still be
        // recognized by its worker's physical launch ID. Never descend.
        for entry in dir.entries()? {
            *left = left.checked_sub(1).ok_or_else(changed)?;
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let child = dir.open_dir_nofollow(entry.file_name())?;
                visit(&parent.join(entry.file_name()), &child.into_std_file())?;
            }
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn removals(&mut self, store: &Store, dir: &Dir) -> io::Result<()> {
        use crate::lineage::recovery::Recovery;
        for (index, entry) in dir.entries()?.enumerate() {
            if index >= 4096 {
                return Err(changed());
            }
            let name = entry?.file_name();
            let id = name
                .to_str()
                .and_then(|s| s.parse::<uuid::Uuid>().ok())
                .ok_or_else(changed)?;
            if name != std::ffi::OsStr::new(&id.to_string()) {
                return Err(changed());
            }
            let record = Recovery::read(store, id)?;
            if !local(record.working()) {
                return Err(changed());
            }
            self.claims
                .insert(spelling::key(record.working()), Claim::Reserved);
        }
        Ok(())
    }
}

impl Store {
    /// 'visit' compares directory IDs using the platform-specific representation
    /// in the PTY journal. No owner-visible path comes from a Git pointer.
    pub fn history_places(
        &self,
        mut visit: impl FnMut(&Path, &File) -> io::Result<()>,
    ) -> io::Result<Places> {
        let profile = root(&crate::canonical_path(self.profile_dir())?)?;
        let text = read_single_config(&profile, catalog_recovery::FILE, 16 * 1024 * 1024)?
            .ok_or_else(changed)?;
        let catalog = serde_json::from_str::<Catalog>(&text)?;
        if catalog.version != 1 || catalog.projects.len() > 256 {
            return Err(changed());
        }
        let mut places = Places {
            complete: absent(&profile, "reconnect-project.json"),
            ..Places::default()
        };
        if let Some(dir) = child(&profile, "worktree-removals")? {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                places.complete &= places.removals(self, &dir).is_ok();
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            {
                places.complete &= dir.entries()?.next().is_none();
            }
        }
        for p in &catalog.projects {
            places
                .claims
                .insert(spelling::key(&p.path), Claim::Registered);
        }
        for path in catalog.archived.values().flatten() {
            places.claims.insert(spelling::key(path), Claim::Archived);
        }
        for (path, record) in catalog.checkout_archives.values().flatten() {
            match record.archived() {
                Ok(true) => {
                    places.claims.insert(spelling::key(path), Claim::Archived);
                }
                Ok(false) => {
                    places
                        .claims
                        .entry(spelling::key(path))
                        .or_insert(Claim::Registered);
                }
                Err(_) => {
                    places.claims.insert(spelling::key(path), Claim::Reserved);
                    places.complete = false;
                }
            }
        }
        let mut left = 4096;
        for p in &catalog.projects {
            if places
                .project(self, &catalog, p, &mut left, &mut visit)
                .is_err()
            {
                places.complete = false;
            }
        }
        for path in catalog
            .metadata
            .values()
            .flat_map(|rows| rows.keys())
            .chain(catalog.references.values().flat_map(|rows| rows.keys()))
        {
            places
                .claims
                .entry(spelling::key(path))
                .or_insert(Claim::Reserved);
        }
        Ok(places)
    }
}
