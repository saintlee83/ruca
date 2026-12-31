//! Reconnect a missing local folder record to an existing, explicitly selected directory.
use super::{Folder, Update, creation};
use crate::{Catalog, ProjectKind, Store, canonical_path, invalid};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use std::sync::Mutex;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Folder relocation is outside the approved registration or destination",
    )
}
fn conflict() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Original path still exists or the destination overlaps another registration",
    )
}
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

// Use handle identities as well as strings on case-folding filesystems and aliased mounts.
fn ancestry(path: &Path) -> io::Result<(Vec<(u64, u64)>, bool)> {
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Ok((Vec::new(), false));
    }
    let volume = path.ancestors().last().ok_or_else(denied)?;
    let mut dir = Dir::open_ambient_dir(volume, cap_std::ambient_authority())?;
    let mut ids = vec![creation::id(&dir)?];
    for name in path.strip_prefix(volume).map_err(|_| denied())? {
        match dir.open_dir_nofollow(name) {
            Ok(child) => {
                #[cfg(windows)]
                if cap_std::fs::MetadataExt::file_attributes(&child.dir_metadata()?) & 0x400 != 0 {
                    return Err(denied());
                }
                dir = child;
                ids.push(creation::id(&dir)?);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((ids, false)),
            Err(e) => return Err(e),
        }
    }
    Ok((ids, true))
}
fn unique(c: &Catalog, id: &str) -> io::Result<usize> {
    let mut rows = c
        .projects
        .iter()
        .enumerate()
        .filter(|(_, p)| p.kind == ProjectKind::Folder && c.folder_id(p) == id);
    let (index, _) = rows.next().ok_or_else(denied)?;
    if rows.next().is_some() {
        return Err(denied());
    }
    Ok(index)
}

fn missing(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or_else(denied)?;
    let name = path.file_name().ok_or_else(denied)?;
    match creation::directory(parent, false).and_then(|d| d.symlink_metadata(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(conflict()),
        Err(_) => Err(denied()),
    }
}

fn rekey<V>(map: &mut BTreeMap<PathBuf, V>, from: &Path, to: &Path) -> io::Result<()> {
    if map.contains_key(to) {
        return Err(conflict());
    }
    if let Some(v) = map.remove(from) {
        map.insert(to.to_owned(), v);
    }
    Ok(())
}

pub(crate) fn check_scope(
    store: &Store,
    c: &Catalog,
    index: usize,
    from: &Path,
    to: &Path,
    credentials: &[PathBuf],
) -> io::Result<()> {
    if to.parent().is_none() || !to.is_absolute() {
        return Err(denied());
    }
    let (target, complete) = ancestry(to)?;
    let end = target.last().filter(|_| complete).ok_or_else(denied)?;
    let overlaps_target = |other: &Path| -> io::Result<bool> {
        if overlaps(to, other) {
            return Ok(true);
        }
        let (ids, exists) = ancestry(other)?;
        Ok(ids.contains(end) || (exists && ids.last().is_some_and(|root| target.contains(root))))
    };
    if overlaps_target(&canonical_path(store.profile_dir())?)? {
        return Err(denied());
    }
    for (i, p) in c.projects.iter().enumerate() {
        if i != index
            && (overlaps_target(&p.path)?
                || (c.projects[index].path != to && overlaps(from, &p.path)))
        {
            return Err(conflict());
        }
    }
    for file in credentials {
        let absolute = std::iter::once(file.clone()).chain(
            file.try_exists()?
                .then(|| canonical_path(file))
                .transpose()?,
        );
        for path in absolute {
            let parent = canonical_path(path.parent().ok_or_else(denied)?)?;
            // Credentials beside a worktree are allowed; a target enclosing their directory is private.
            if parent.starts_with(to) || ancestry(&parent)?.0.contains(end) {
                return Err(denied());
            }
        }
    }
    if c.projects[index].path != to
        && c.groups
            .values()
            .any(|g| g.projects.iter().any(|path| path == to))
    {
        return Err(conflict());
    }
    for g in c
        .groups
        .values()
        .filter(|g| g.projects.contains(&c.projects[index].path))
    {
        if let Some(base) = &g.parent_path
            && !to.starts_with(base)
        {
            return Err(denied());
        }
    }
    if c.projects[index].path != to {
        missing(from)?;
    }
    Ok(())
}

pub struct RelinkGrant {
    folder_id: String,
    from: PathBuf,
    to: PathBuf,
    target: Dir,
    generation: String,
    applied: String,
    credentials: Vec<PathBuf>,
    receipt: Mutex<Option<Folder>>,
}

impl RelinkGrant {
    /// The owner selects a known ID and an already accessible destination after moving the folder.
    pub fn open(
        store: &Store,
        folder_id: &str,
        to: &Path,
        credentials: &[Option<&Path>],
    ) -> io::Result<Self> {
        if folder_id.trim().is_empty() || folder_id.len() > 16384 || to.to_str().is_none() {
            return Err(invalid(
                "Choose a saved folder ID and an absolute UTF-8 destination",
            ));
        }
        let credentials = credentials
            .iter()
            .flatten()
            .map(std::path::absolute)
            .collect::<io::Result<Vec<_>>>()?;
        store.change_catalog_if(|c| {
            let i = unique(c, folder_id)?;
            let from = c.projects[i].path.clone();
            check_scope(store, c, i, &from, to, &credentials)?;
            let checked = creation::relocation_directory(to)?;
            if canonical_path(to)? != to {
                return Err(invalid("Choose the canonical destination without aliases"));
            }
            let fresh = !c.folder_removal_ids.contains_key(&from);
            let generation = c
                .folder_removal_ids
                .entry(from.clone())
                .or_insert_with(|| Uuid::new_v4().to_string())
                .clone();
            Ok((
                Self {
                    folder_id: folder_id.into(),
                    from,
                    to: to.to_owned(),
                    target: pin(checked)?,
                    generation,
                    applied: Uuid::new_v4().to_string(),
                    credentials,
                    receipt: Mutex::new(None),
                },
                fresh,
            ))
        })
    }

    fn check(&self, store: &Store, c: &Catalog, index: usize) -> io::Result<()> {
        check_scope(store, c, index, &self.from, &self.to, &self.credentials)?;
        if creation::id(&creation::relocation_directory(&self.to).map_err(|_| denied())?)?
            != creation::id(&self.target)?
        {
            return Err(denied());
        }
        Ok(())
    }

    pub fn matches(&self, id: &str, dest: &Path) -> bool {
        self.folder_id == id && self.to == dest
    }

    pub fn apply(&self, store: &Store, req: &Update) -> io::Result<Folder> {
        if !req
            .relink_path()?
            .is_some_and(|p| self.matches(&req.folder_workspace_id, p))
        {
            return Err(denied());
        }
        let mut receipt = self
            .receipt
            .lock()
            .map_err(|_| io::Error::other("Folder grant unavailable"))?;
        let folder = store.change_catalog_if(|c| {
            let i = unique(c, &self.folder_id)?;
            let current = c.projects[i].path.clone();
            let generation = c.folder_removal_ids.get(&current);
            if !((current == self.from && generation == Some(&self.generation))
                || (current == self.to && generation == Some(&self.applied)))
            {
                return Err(denied());
            }
            self.check(store, c, i)?;
            if current == self.to
                && let Some(row) = receipt.as_ref()
            {
                return Ok((row.clone(), false));
            }
            if current != self.to {
                let to = &self.to;
                rekey(&mut c.repo_settings, &current, to)?;
                if let Some(settings) = c.repo_settings.get_mut(to) {
                    settings.location = None;
                }
                for a in c.accounts.values_mut() {
                    rekey(&mut a.repositories, &current, to)?;
                }
                if let Some(rows) = c.metadata.get_mut(&current) {
                    rekey(rows, &current, to)?;
                }
                rekey(&mut c.metadata, &current, to)?;
                if let Some(rows) = c.references.get_mut(&current) {
                    rekey(rows, &current, to)?;
                }
                rekey(&mut c.references, &current, to)?;
                if let Some(rows) = c.archived.get_mut(&current) {
                    if rows.contains(to) {
                        return Err(conflict());
                    }
                    if rows.remove(&current) {
                        rows.insert(to.clone());
                    }
                }
                rekey(&mut c.archived, &current, to)?;
                rekey(&mut c.folder_creations, &current, to)?;
                rekey(&mut c.folder_ids, &current, to)?;
                c.folder_ids.insert(to.clone(), self.folder_id.clone());
                rekey(&mut c.folder_removal_ids, &current, to)?;
                c.folder_removal_ids
                    .insert(to.clone(), self.applied.clone());
                if let Some((project, workspace)) = &mut c.selected
                    && project == &current
                {
                    *project = to.clone();
                    if workspace == &current {
                        *workspace = to.clone();
                    }
                }
                for group in c.groups.values_mut() {
                    for path in &mut group.projects {
                        if *path == current {
                            *path = to.clone();
                        }
                    }
                }
                c.projects[i].path = to.clone();
                c.metadata
                    .entry(to.clone())
                    .or_default()
                    .entry(to.clone())
                    .or_default()
                    .folder
                    .touch()?;
            }
            let p = &c.projects[i];
            let group = c.groups.values().rev().find_map(|g| {
                g.projects
                    .iter()
                    .position(|path| path == &p.path)
                    .map(|i| (g.id.clone(), i as i64))
            });
            let archived = c.archived.get(&p.path).is_some_and(|s| s.contains(&p.path));
            let m = c
                .metadata
                .get(&p.path)
                .and_then(|rows| rows.get(&p.path))
                .cloned()
                .unwrap_or_default();
            Ok((
                Folder::from_record(p, self.folder_id.clone(), &m, group, archived),
                current != self.to,
            ))
        })?;
        *receipt = Some(folder.clone());
        Ok(folder)
    }
}

#[cfg(not(windows))]
fn pin(dir: Dir) -> io::Result<Dir> {
    Ok(dir)
}
#[cfg(windows)]
fn pin(dir: Dir) -> io::Result<Dir> {
    use cap_std::fs::{OpenOptions, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut options = OpenOptions::new();
    options
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    let file = dir.open_with(".", &options)?;
    Ok(Dir::from_std_file(file.into_std()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ProjectKind, folders::Changes};
    use serde_json::json;
    use std::fs;

    fn request(id: &str, path: &Path) -> Update {
        Update {
            folder_workspace_id: id.to_owned(),
            require_unique_id: Some(true),
            updates: Changes::relink(path.to_owned()),
        }
    }
    #[test]
    fn folder_relink_read_grants_do_not_modify_a_legacy_catalog() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = canonical_path(tmp.path())?;
        let store = Store::new(root.join("profile"));
        let folder = root.join("plain");
        fs::create_dir(&folder)?;
        store.add_as(&folder, ProjectKind::Folder)?;
        let file = store.profile_dir().join("projects.json");
        let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
        legacy.as_object_mut().unwrap().remove("folder_removal_ids");
        let bytes = serde_json::to_vec(&legacy)?;
        fs::write(&file, &bytes)?;
        let scope = store.folder_registration(&folder)?;
        let id = scope.folder_workspace_id.clone();
        let scopes = BTreeMap::from([(id.clone(), scope)]);
        let mut before = store.folders()?;
        before.restrict_to_registrations(&scopes);
        assert_eq!(before.rows.len(), 1);
        assert_eq!(fs::read(&file)?, bytes);
        store.remove(&folder)?;
        store.add_as(&folder, ProjectKind::Folder)?;
        let mut after = store.folders()?;
        after.restrict_to_registrations(&scopes);
        assert!(after.rows.is_empty());
        Ok(())
    }

    #[test]
    fn folder_relink_preserves_catalog_identity_metadata_selection_and_retries() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = canonical_path(tmp.path())?;
        let profile = root.join("private");
        let store = Store::new(profile.clone());
        let old = root.join("folder");
        let to = root.join("relocated");
        fs::create_dir(&old)?;
        fs::write(old.join("original.txt"), b"unchanged")?;
        let p = store.add_as(&old, ProjectKind::Folder)?;
        let id = store.folders()?.rows.pop().unwrap().id;
        let group = store.create_group("Desk", None, Some(&root))?;
        store.move_group_project(&old, Some(&group.id), None)?;
        let patch = serde_json::from_value(
            json!({"folderWorkspaceId":id,"updates":{"name":"Research","comment":"notes","isUnread":true,"isPinned":true,"manualOrder":4.25,"lastActivityAt":123.75}}),
        )?;
        store.update_folder_as_owner(patch)?;
        let row = crate::workspaces(&p)?.pop().unwrap();
        store.select_workspace(&p, &row)?;
        fs::rename(&old, &to)?;
        let moved = serde_json::to_value(store.update_folder_as_owner(request(&id, &to))?)?;
        assert_eq!(moved["id"], id);
        for (key, expected) in [
            ("projectGroupId", json!(group.id)),
            ("name", json!("Research")),
            ("comment", json!("notes")),
            ("isUnread", json!(true)),
            ("isPinned", json!(true)),
            ("manualOrder", json!(4.25)),
            ("lastActivityAt", json!(123.75)),
            ("folderPath", json!(to)),
        ] {
            assert_eq!(moved[key], expected);
        }
        assert_eq!(store.selected_workspace()?.1.path, to);
        let bytes = fs::read(profile.join("projects.json"))?;
        assert_eq!(
            serde_json::to_value(store.update_folder_as_owner(request(&id, &to))?)?,
            moved
        );
        assert_eq!(fs::read(profile.join("projects.json"))?, bytes);
        assert_eq!(fs::read(to.join("original.txt"))?, b"unchanged");
        fs::create_dir(&old)?;
        let new = store.add_as(&old, ProjectKind::Folder)?;
        assert_eq!(new.path, old);
        let all = store.folders()?.rows;
        assert_eq!(all.len(), 2);
        assert_ne!(all.iter().find(|r| r.folder_path == old).unwrap().id, id);
        assert_eq!(all.iter().find(|r| r.folder_path == to).unwrap().id, id);
        Ok(())
    }

    #[test]
    fn folder_relink_refuses_conflicts_profile_stale_target_old_source_and_credentials()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = canonical_path(tmp.path())?;
        let old = root.join("source");
        let to = root.join("target");
        let claimed = root.join("registered");
        let store = Store::new(root.join("profile"));
        for d in [&old, &to, &claimed] {
            fs::create_dir(d)?;
        }
        store.add_as(&old, ProjectKind::Folder)?;
        let id = store.folders()?.rows.pop().unwrap().id;
        store.add_as(&claimed, ProjectKind::Folder)?;
        assert!(RelinkGrant::open(&store, &id, &to, &[]).is_err());
        fs::rename(&old, root.join("moved-data"))?;
        fs::create_dir(claimed.join("child"))?;
        fs::create_dir(to.join(".git"))?;
        assert!(RelinkGrant::open(&store, &id, &to, &[]).is_err());
        fs::remove_dir(to.join(".git"))?;
        for denied in [
            &claimed,
            &claimed.join("child"),
            &root,
            &root.join("profile"),
        ] {
            assert!(
                RelinkGrant::open(&store, &id, denied, &[]).is_err(),
                "{denied:?}"
            );
        }
        let alias = root.join("REGISTERED");
        if alias.is_dir() {
            assert!(RelinkGrant::open(&store, &id, &alias, &[]).is_err());
        }
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&to, &link)?;
            assert!(RelinkGrant::open(&store, &id, &link, &[]).is_err());
        }
        fs::write(to.join(".orca-create-stage-payload"), b"")?;
        assert!(RelinkGrant::open(&store, &id, &to, &[]).is_err());
        fs::remove_file(to.join(".orca-create-stage-payload"))?;
        let cred = to.join("private-link");
        assert!(RelinkGrant::open(&store, &id, &to, &[Some(&cred)]).is_err());
        let pin = RelinkGrant::open(&store, &id, &to, &[])?;
        fs::rename(&to, root.join("saved-target"))?;
        fs::create_dir(&to)?;
        assert!(pin.apply(&store, &request(&id, &to)).is_err());
        assert_eq!(
            store
                .folders()?
                .rows
                .iter()
                .find(|r| r.id == id)
                .unwrap()
                .folder_path,
            old
        );
        fs::remove_dir(&to)?;
        fs::rename(root.join("saved-target"), &to)?;
        fs::write(&old, b"new owner's file")?;
        assert!(pin.apply(&store, &request(&id, &to)).is_err());
        assert_eq!(fs::read(&old)?, b"new owner's file");
        fs::remove_file(&old)?;
        store.add_as(&to, ProjectKind::Folder)?;
        assert!(pin.apply(&store, &request(&id, &to)).is_err());
        Ok(())
    }
}
