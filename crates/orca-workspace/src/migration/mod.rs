//! Offline replay of v1 orcad catalog, blob and scrollback migration requests.
mod capture;
#[cfg(test)]
mod tests;
mod wire;
use crate::{
    Catalog, Project, ProjectKind, Store, groups::Group, import::register_import, invalid,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use capture::Capture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use wire::{Blob, Content, Manifest, Payload, digest, hash_manifest, hex};

const CHANNEL_LIMIT: u64 = 256 * 1024 * 1024;
const LINE_LIMIT: usize = 16 * 1024 * 1024;
const CHUNK_BYTES: usize = 128 * 1024;
type BlobKey = (String, String);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub migration_id: String,
    pub manifest_sha256: String,
    /// Identifies both the manifest and the committed, sorted opaque-blob inventory.
    pub bundle_sha256: String,
    pub repositories: usize,
    pub active_folders: usize,
    pub archived_folders: usize,
    pub project_groups: usize,
    pub blobs: usize,
    pub snapshots: usize,
    pub content_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_map: Option<PathMap>,
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn verify(path: &Path) -> io::Result<Receipt> {
    Ok(Capture::read(path, tempfile::tempdir()?)?.receipt)
}

/// Rebase original absolute project paths onto an existing local directory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathMap {
    pub source_root: PathBuf,
    pub local_root: PathBuf,
}

impl PathMap {
    fn checked(&self) -> io::Result<Self> {
        if !self.source_root.is_absolute()
            || self
                .source_root
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            return Err(invalid("Expected an absolute source root without '..'"));
        }
        Ok(Self {
            source_root: self.source_root.clone(),
            local_root: crate::directory(&self.local_root)?,
        })
    }
}

fn local_path(path: &Path, mapping: Option<&PathMap>) -> io::Result<PathBuf> {
    let Some(mapping) = mapping else {
        return Ok(path.to_owned());
    };
    let suffix = path.strip_prefix(&mapping.source_root).map_err(|_| {
        invalid(format!(
            "Path outside the selected source root: {}",
            path.display()
        ))
    })?;
    if suffix
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(invalid("Invalid mapped project path"));
    }
    let local = crate::canonical_path(&mapping.local_root.join(suffix))?;
    if !local.starts_with(&mapping.local_root) {
        return Err(invalid("Mapped project escapes the selected local root"));
    }
    Ok(local)
}

fn activate(payload: &Payload, catalog: &mut Catalog, mapping: Option<&PathMap>) -> io::Result<()> {
    for g in &payload.project_groups {
        if catalog.groups.contains_key(&g.id) {
            return Err(invalid(format!(
                "Project group ID already registered: {}",
                g.id
            )));
        }
        if let Some(settings) = &g.hook_settings {
            settings.validate()?;
        }
        let group = Group {
            id: g.id.clone(),
            name: crate::groups::label(&g.name)?,
            parent_group_id: g.parent_group_id.clone(),
            parent_path: g
                .parent_path
                .as_ref()
                .map(|p| local_path(p, mapping).and_then(|x| crate::directory(&x)))
                .transpose()?,
            is_collapsed: g.is_collapsed,
            tab_order: g.tab_order,
            color: g.color.clone(),
            projects: Vec::new(),
            created_from: g
                .created_from
                .unwrap_or(crate::groups::CreatedFrom::Migration),
            created_at: g.created_at.unwrap_or_default(),
            updated_at: g.updated_at.unwrap_or_default(),
            root_project_order: g.root_project_order,
            hook_settings: g.hook_settings.clone(),
        };
        catalog.groups.insert(g.id.clone(), group);
    }
    let repos = payload.repositories.iter().map(|r| {
        (
            &r.path,
            r.kind.unwrap_or(ProjectKind::Git),
            r.display_name.as_str(),
            &r.id,
            r.project_group_id.as_deref(),
            r.project_group_order,
            r.symlink_paths.as_slice(),
        )
    });
    let folders = payload
        .folder_workspaces
        .iter()
        .filter(|f| !f.is_archived)
        .map(|f| {
            (
                &f.folder_path,
                ProjectKind::Folder,
                f.name.as_str(),
                &f.id,
                Some(f.project_group_id.as_str()),
                f.sort_order,
                &[][..],
            )
        });
    let mut paths = BTreeSet::new();
    let mut grouped = BTreeMap::<&str, Vec<(f64, &str, PathBuf)>>::new();
    for (path, kind, name, id, group, order, links) in repos.chain(folders) {
        let mut project = Project::from_path(&local_path(path, mapping)?, kind)?;
        if let Some(m) = mapping
            && !project.path.starts_with(&m.local_root)
        {
            return Err(invalid(
                "Resolved Git root lies outside the selected local root",
            ));
        }
        if !paths.insert(project.path.clone()) {
            return Err(invalid(
                "Multiple imported projects resolve to the same local path",
            ));
        }
        if !name.trim().is_empty() {
            project.name = name.to_owned();
        }
        let registered = register_import(catalog, project, links)?;
        if let Some(order) = order {
            catalog
                .repo_settings
                .entry(registered.path.clone())
                .or_default()
                .project_group_order = Some(order);
        }
        if let Some(group) = group {
            if catalog
                .groups
                .values()
                .any(|old| old.projects.contains(&registered.path))
            {
                return Err(invalid("Project already belongs to a local group"));
            }
            grouped.entry(group).or_default().push((
                order.unwrap_or(f64::INFINITY),
                id.as_str(),
                registered.path,
            ));
        }
    }
    for (id, mut rows) in grouped {
        rows.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| (&a.1, &a.2).cmp(&(&b.1, &b.2)))
        });
        let group = catalog
            .groups
            .get_mut(id)
            .ok_or_else(|| invalid("Unlisted target project group"))?;
        group.projects = rows.into_iter().map(|(_, _, path)| path).collect();
    }
    Ok(())
}

fn check_archive(existing: &Path, staged: &Path) -> io::Result<()> {
    if !existing.symlink_metadata()?.is_dir() {
        return Err(invalid("Invalid migration archive directory"));
    }
    let metadata = existing.join("commit.json");
    if !metadata.symlink_metadata()?.is_file() {
        return Err(invalid("Invalid migration archive metadata"));
    }
    let prior: Value = serde_json::from_reader(File::open(metadata)?.take(LINE_LIMIT as u64 + 1))?;
    let current: Value = serde_json::from_reader(File::open(staged.join("commit.json"))?)?;
    if hash_manifest(&prior["manifest"])? != hash_manifest(&current["manifest"])?
        || wire::blob_inventory(&prior)? != wire::blob_inventory(&current)?
    {
        return Err(invalid("Stored migration metadata differs"));
    }
    let objects = existing.join("objects");
    if !objects.symlink_metadata()?.is_dir() {
        return Err(invalid("Invalid migration object directory"));
    }
    for item in fs::read_dir(staged.join("objects"))? {
        let item = item?;
        let name = item.file_name();
        let p = objects.join(&name);
        let info = p.symlink_metadata()?;
        if !info.is_file() || info.len() != item.metadata()?.len() {
            return Err(invalid("Stored migration object length differs"));
        }
        let mut hash = Sha256::new();
        io::copy(&mut File::open(p)?, &mut hash)?;
        if name.to_str() != Some(format!("{:x}", hash.finalize()).as_str()) {
            return Err(invalid("Stored migration object SHA-256 mismatch"));
        }
    }
    Ok(())
}

impl Store {
    pub fn migration_receipts(&self) -> io::Result<BTreeMap<String, Receipt>> {
        Ok(self.catalog()?.migrations)
    }

    /// The receipt, active project rows and groups are one atomic catalog replacement.
    /// Content is synced first. A retry can adopt an archive left by an interrupted commit.
    pub fn apply_migration(&self, path: &Path, mapping: Option<&PathMap>) -> io::Result<Receipt> {
        let mapping = mapping.map(PathMap::checked).transpose()?;
        let root = self.profile_dir().join("legacy-migrations");
        fs::create_dir_all(&root)?;
        let mut capture = Capture::read(
            path,
            tempfile::Builder::new()
                .prefix(".import-")
                .tempdir_in(&root)?,
        )?;
        capture.receipt.path_map = mapping.clone();
        let destination = root.join(&capture.receipt.bundle_sha256);
        self.change_catalog(|catalog| {
            let prior = catalog.migrations.get(&capture.receipt.migration_id);
            if let Some(prior) = prior
                && prior != &capture.receipt
            {
                return Err(invalid(
                    "Migration ID already committed with different content or path mapping",
                ));
            }
            if prior.is_none() {
                activate(&capture.manifest.payload, catalog, mapping.as_ref())?;
            }
            if destination.try_exists()? {
                check_archive(&destination, capture.stage.path())?;
            } else {
                fs::rename(capture.stage.path(), &destination)?;
                sync_dir(&root)?;
            }
            catalog.migrations.insert(
                capture.receipt.migration_id.clone(),
                capture.receipt.clone(),
            );
            Ok(capture.receipt)
        })
    }
}
