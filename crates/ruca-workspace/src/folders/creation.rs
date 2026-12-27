//! Register one existing directory in one owner-selected group. The filesystem is only inspected.
use super::{Folder, attachments::Attachment, task::LinkedTask};
use crate::{
    Project, ProjectKind, Store, canonical_path, invalid,
    workspace_meta::{Metadata, Patch},
};
use cap_fs_ext::{DirExt, MetadataExt};
use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Create {
    pub project_group_id: String,
    #[serde(
        default,
        deserialize_with = "selected_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub folder_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_task: Option<Box<LinkedTask>>,
    #[serde(
        default,
        deserialize_with = "super::update::present",
        skip_serializing_if = "Option::is_none"
    )]
    linked_items: Option<Vec<Attachment>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    run_hooks: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_decision: Option<String>,
}

impl Create {
    /// Register an existing local directory without running hooks.
    pub fn local(group: String, path: Option<PathBuf>, name: Option<String>) -> Self {
        Self {
            project_group_id: group,
            folder_path: path,
            name,
            connection_id: None,
            linked_task: None,
            linked_items: None,
            run_hooks: false,
            setup_decision: None,
        }
    }
}

fn selected_path<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<PathBuf>, D::Error> {
    Ok(Option::<PathBuf>::deserialize(input)?
        .filter(|p| !p.to_str().is_some_and(|s| s.trim().is_empty())))
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Creation {
    generation: String,
    request: String,
    at: u64,
    position: i64,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Folder or project group is outside the approved creation scope",
    )
}

fn conflict() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Directory already has a different registration or creation request",
    )
}

fn present(dir: &Dir, name: &str) -> io::Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn directory(path: &Path, plain: bool) -> io::Result<Dir> {
    checked_directory(path, plain, false)
}

pub(super) fn relocation_directory(path: &Path) -> io::Result<Dir> {
    checked_directory(path, true, true)
}

fn checked_directory(path: &Path, plain: bool, exclude_git_ancestors: bool) -> io::Result<Dir> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(invalid(
            "Choose an existing absolute directory without parent traversal",
        ));
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
    {
        return Err(denied());
    }
    let volume = path.ancestors().last().ok_or_else(denied)?;
    let mut dir = Dir::open_ambient_dir(volume, cap_std::ambient_authority())?;
    for name in path.strip_prefix(volume).map_err(|_| denied())? {
        let name = name.to_str().ok_or_else(denied)?;
        if crate::spelling::is_git(name.as_ref())
            || name.to_ascii_lowercase().starts_with(".orca-create-stage-")
        {
            return Err(denied());
        }
        dir = dir.open_dir_nofollow(name)?;
        #[cfg(windows)]
        if cap_std::fs::MetadataExt::file_attributes(&dir.dir_metadata()?) & 0x400 != 0 {
            return Err(denied());
        }
        if (exclude_git_ancestors && present(&dir, ".git")?)
            || present(&dir, ".orca-create-stage-payload")?
            || (present(&dir, "HEAD")?
                && (present(&dir, "objects")? || present(&dir, "commondir")?))
        {
            return Err(denied());
        }
    }
    if plain && present(&dir, ".git")? {
        return Err(invalid("Choose a plain folder"));
    }
    Ok(dir)
}

pub(super) fn id(dir: &Dir) -> io::Result<(u64, u64)> {
    let m = dir.dir_metadata()?;
    Ok((m.dev(), m.ino()))
}

pub struct CreationGrant {
    group_id: String,
    group_name: String,
    parent_group_id: Option<String>,
    parent_path: Option<PathBuf>,
    path: PathBuf,
    directory: Dir,
    parent_directory: Option<Dir>,
    // A retry on a live grant must not resurrect a record the owner has removed or replaced.
    created: Mutex<Option<String>>,
}

impl CreationGrant {
    pub fn open(store: &Store, group_id: &str, path: Option<&Path>) -> io::Result<Self> {
        let group = store
            .catalog()?
            .groups
            .remove(group_id)
            .ok_or_else(denied)?;
        let selected = path
            .or(group.parent_path.as_deref())
            .ok_or_else(|| invalid("Choose an existing folder for this group"))?;
        let absolute = std::path::absolute(selected)?;
        let selected_dir = directory(&absolute, true)?;
        let path = canonical_path(&absolute)?;
        if group
            .parent_path
            .as_ref()
            .is_some_and(|base| !path.starts_with(base))
            || path.starts_with(canonical_path(store.profile_dir())?)
            || id(&selected_dir)? != id(&directory(&path, true)?)?
        {
            return Err(denied());
        }
        let parent_directory = group
            .parent_path
            .as_deref()
            .map(|base| directory(base, false))
            .transpose()?;
        Ok(Self {
            group_id: group.id,
            group_name: group.name,
            parent_group_id: group.parent_group_id,
            parent_path: group.parent_path,
            path,
            directory: selected_dir,
            parent_directory,
            created: Mutex::new(None),
        })
    }

    pub fn matches(&self, request: &Create) -> bool {
        self.group_id == request.project_group_id
            && request
                .folder_path
                .as_deref()
                .or(self.parent_path.as_deref())
                == Some(self.path.as_path())
    }

    pub fn create(&self, store: &Store, mut request: Create) -> io::Result<Folder> {
        if !self.matches(&request) {
            return Err(denied());
        }
        if request
            .connection_id
            .as_deref()
            .is_some_and(|s| !s.is_empty())
            || request.run_hooks
            || request
                .setup_decision
                .as_deref()
                .is_some_and(|s| s != "skip")
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Only local existing folders with setup hooks skipped are supported",
            ));
        }
        if let Some(task) = request.linked_task.as_mut() {
            task.normalize()?;
        }
        let patch = Patch {
            name: request.name.filter(|s| !s.is_empty()),
            ..Default::default()
        };
        patch.validate()?;
        let mut metadata = Metadata::default();
        patch.apply(&mut metadata);
        metadata.folder.linked_task = request.linked_task;
        let prior = (
            &self.group_id,
            &self.path,
            &metadata.name,
            &metadata.folder.linked_task,
        );
        let bytes = if let Some(items) = request.linked_items {
            metadata.folder.apply_attachments(None, Some(items), None)?;
            serde_json::to_vec(&(
                &self.group_id,
                &self.path,
                &metadata.name,
                &metadata.folder.linked_task,
                &metadata.folder.linked_items,
            ))?
        } else {
            // Catalogs created by older hosts already store this four-field fingerprint.
            serde_json::to_vec(&prior)?
        };
        let fingerprint = format!("{:x}", Sha256::digest(bytes));
        let mut consumed = self
            .created
            .lock()
            .map_err(|_| io::Error::other("Folder grant unavailable"))?;
        let (row, generation) = store.change_catalog(|catalog| {
            let group = catalog.groups.get(&self.group_id).ok_or_else(denied)?;
            if group.name != self.group_name
                || group.parent_group_id != self.parent_group_id
                || group.parent_path != self.parent_path
                || id(&directory(&self.path, true).map_err(|_| denied())?)? != id(&self.directory)?
            {
                return Err(denied());
            }
            if let (Some(base), Some(pin)) = (&group.parent_path, &self.parent_directory)
                && id(&directory(base, false).map_err(|_| denied())?)? != id(pin)?
            {
                return Err(denied());
            }

            let mut candidates = catalog.projects.iter().filter(|p| p.path == self.path);
            let existing = candidates.next();
            let (project, mark) = if let Some(p) = existing {
                if candidates.next().is_some()
                    || p.kind != ProjectKind::Folder
                    || !group.projects.contains(&self.path)
                {
                    return Err(conflict());
                }
                let mark = catalog
                    .folder_creations
                    .get(&self.path)
                    .cloned()
                    .ok_or_else(conflict)?;
                if mark.request != fingerprint
                    || consumed.as_ref().is_some_and(|g| g != &mark.generation)
                {
                    return Err(conflict());
                }
                (p.clone(), mark)
            } else {
                if consumed.is_some()
                    || catalog
                        .groups
                        .values()
                        .any(|g| g.projects.contains(&self.path))
                {
                    return Err(conflict());
                }
                metadata.folder.touch()?;
                let position = group.projects.len() as i64;
                let mark = Creation {
                    generation: uuid::Uuid::new_v4().to_string(),
                    request: fingerprint,
                    at: metadata.folder.updated_at.unwrap_or_default(),
                    position,
                };
                let p = Project::local(self.path.clone(), ProjectKind::Folder)?;
                metadata.folder.created_at = Some(mark.at);
                catalog
                    .folder_creations
                    .insert(self.path.clone(), mark.clone());
                catalog.register(p.clone())?;
                catalog
                    .groups
                    .get_mut(&self.group_id)
                    .ok_or_else(denied)?
                    .projects
                    .push(self.path.clone());
                catalog
                    .metadata
                    .entry(self.path.clone())
                    .or_default()
                    .insert(self.path.clone(), metadata.clone());
                (p, mark)
            };
            // Replays return the original creation response, without exposing subsequent private edits.
            metadata.folder.updated_at = Some(mark.at);
            metadata.folder.created_at = Some(mark.at);
            Ok((
                Folder::from_record(
                    &project,
                    catalog.folder_id(&project),
                    &metadata,
                    Some((self.group_id.clone(), mark.position)),
                    false,
                ),
                mark.generation,
            ))
        })?;
        *consumed = Some(generation);
        Ok(row)
    }
}

impl Store {
    pub fn create_folder(&self, mut request: Create) -> io::Result<Folder> {
        let grant = CreationGrant::open(
            self,
            &request.project_group_id,
            request.folder_path.as_deref(),
        )?;
        request.folder_path = Some(grant.path.clone());
        grant.create(self, request)
    }
}
