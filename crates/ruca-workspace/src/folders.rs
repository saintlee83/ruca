//! Saved plain-folder metadata and bounded, local path-status reads.
use crate::{Project, ProjectKind, Store, invalid, workspace_meta::Metadata};
mod attachments;
pub(crate) mod worktrees;
pub use worktrees::{AttachedWorktree, WorktreeList};
mod creation;
mod relink;
mod removal;
pub use relink::RelinkGrant;
pub(crate) use relink::check_scope as check_move;
mod task;
mod update;
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
pub use creation::{Create, CreationGrant};
pub(crate) use creation::{Creation, relocation_directory};
pub use removal::{Delete, FolderRegistration, RemovalGrant};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
};
pub(crate) use update::Fields;
pub use update::{Changes, Update};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: String,
    pub project_group_id: Option<String>,
    pub name: String,
    pub folder_path: PathBuf,
    pub comment: String,
    pub is_archived: bool,
    pub is_unread: bool,
    pub is_pinned: bool,
    pub sort_order: Number,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manual_order: Option<Number>,
    linked_task: Option<Box<task::LinkedTask>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    linked_items: Option<Vec<attachments::Attachment>>,
    last_activity_at: Number,
    created_at: u64,
    updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_status: Option<String>,
}

impl Folder {
    pub(crate) fn default_id(project: &Project) -> String {
        format!("{}::{}", project.runtime_id(), project.path.display())
    }

    fn from_record(
        p: &Project,
        id: String,
        m: &Metadata,
        group: Option<(String, i64)>,
        archived: bool,
    ) -> Self {
        let (project_group_id, position) = group.unzip();
        Self {
            id,
            project_group_id,
            name: m.name.clone().unwrap_or_else(|| p.name.clone()),
            folder_path: p.path.clone(),
            comment: m.comment.clone(),
            is_archived: archived,
            is_unread: m.unread,
            is_pinned: m.pinned,
            sort_order: m
                .folder
                .sort_order
                .clone()
                .unwrap_or_else(|| m.order.or(position).unwrap_or_default().into()),
            manual_order: m.folder.manual_order.clone(),
            workspace_status: m.status.clone(),
            linked_task: m.folder.linked_task.clone(),
            linked_items: m.folder.linked_items.clone(),
            last_activity_at: m
                .folder
                .last_activity_at
                .clone()
                .unwrap_or_else(|| 0.into()),
            created_at: m.folder.created_at.unwrap_or_default(),
            updated_at: m.folder.updated_at.unwrap_or_default(),
        }
    }
}

pub struct Folders {
    pub rows: Vec<Folder>,
    groups: BTreeMap<String, PathBuf>,
    generations: BTreeMap<PathBuf, String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "scope",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Selector {
    FolderWorkspace {
        folder_workspace_id: String,
    },
    ProjectGroup {
        project_group_id: String,
    },
    Path {
        path: PathBuf,
        connection_id: Option<String>,
    },
}

#[derive(Serialize)]
pub struct PathStatus {
    pub path: PathBuf,
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

impl Store {
    /// A folder remains a catalog record while its directory is missing or archived.
    pub fn folders(&self) -> io::Result<Folders> {
        let mut c = self.catalog()?;
        let mut membership = BTreeMap::new();
        for group in c.groups.values() {
            for (position, path) in group.projects.iter().enumerate() {
                membership.insert(path.clone(), (group.id.clone(), position as i64));
            }
        }
        let mut rows = Vec::new();
        for p in c
            .projects
            .into_iter()
            .filter(|p| p.kind == ProjectKind::Folder)
        {
            let m = c
                .metadata
                .remove(&p.path)
                .and_then(|mut m| m.remove(&p.path))
                .unwrap_or_default();
            let archived = c.archived.get(&p.path).is_some_and(|s| s.contains(&p.path));
            let entry = membership.remove(&p.path);
            let id = c
                .folder_ids
                .remove(&p.path)
                .unwrap_or_else(|| Folder::default_id(&p));
            rows.push(Folder::from_record(&p, id, &m, entry, archived));
        }
        let groups = c
            .groups
            .into_iter()
            .filter_map(|(id, g)| g.parent_path.map(|p| (id, p)))
            .collect();
        Ok(Folders {
            rows,
            groups,
            generations: c.folder_removal_ids,
        })
    }
}

impl Folders {
    pub fn restrict_to_registrations(&mut self, grants: &BTreeMap<String, FolderRegistration>) {
        self.rows.retain(|f| {
            grants
                .get(&f.id)
                .is_some_and(|g| g.current(&f.id, &f.folder_path, &self.generations))
        });
    }

    /// Resolve saved identifiers without touching the target filesystem.
    pub fn path_for<'a>(&'a self, selector: &'a Selector) -> Option<&'a Path> {
        match selector {
            Selector::FolderWorkspace {
                folder_workspace_id,
            } => self
                .rows
                .iter()
                .find(|f| f.id == *folder_workspace_id)
                .map(|f| f.folder_path.as_path()),
            Selector::ProjectGroup { project_group_id } => {
                self.groups.get(project_group_id).map(PathBuf::as_path)
            }
            Selector::Path { path, .. } => Some(path),
        }
    }

    pub fn status(&self, selector: &Selector) -> io::Result<PathStatus> {
        let path = self
            .path_for(selector)
            .ok_or_else(|| invalid("Unknown registered folder or group root"))?;
        if path.to_str().is_none()
            || !path.is_absolute()
            || path.components().any(|p| p == Component::ParentDir)
        {
            return Err(invalid(
                "Choose an absolute UTF-8 folder path without parent traversal",
            ));
        }
        let reason = if matches!(
            selector,
            Selector::Path {
                connection_id: Some(_),
                ..
            }
        ) {
            Some("unavailable")
        } else {
            probe(path).unwrap_or_else(|e| {
                Some(match e.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => "missing",
                    _ => "unavailable",
                })
            })
        };
        Ok(PathStatus {
            path: path.to_owned(),
            exists: reason.is_none(),
            reason,
        })
    }
}

fn probe(path: &Path) -> io::Result<Option<&'static str>> {
    #[cfg(windows)]
    if matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..) | std::path::Prefix::DeviceNS(..) | std::path::Prefix::Verbatim(..)))
    {
        return Ok(Some("unavailable"));
    }
    let root = path
        .ancestors()
        .last()
        .ok_or_else(|| invalid("Missing filesystem root"))?;
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    let mut parts = path
        .strip_prefix(root)
        .map_err(io::Error::other)?
        .iter()
        .peekable();
    while let Some(name) = parts.next() {
        let entry = dir.symlink_metadata(name)?;
        if entry.is_symlink() {
            return Ok(Some("unavailable"));
        }
        #[cfg(windows)]
        {
            use cap_std::fs::MetadataExt;
            if entry.file_attributes() & 0x400 != 0 {
                return Ok(Some("unavailable"));
            }
        }
        if !entry.is_dir() {
            return Ok(Some(if parts.peek().is_none() {
                "not-directory"
            } else {
                "missing"
            }));
        }
        if parts.peek().is_some() {
            dir = dir.open_dir_nofollow(name)?;
        }
    }
    Ok(None)
}

impl crate::Catalog {
    pub(crate) fn folder_id(&self, p: &Project) -> String {
        self.folder_ids
            .get(&p.path)
            .cloned()
            .unwrap_or_else(|| Folder::default_id(p))
    }
}
