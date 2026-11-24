use crate::{Project, ProjectKind, Store, invalid, register};
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};

#[derive(Deserialize)]
struct Export {
    ok: bool,
    result: RepoList,
}

#[derive(Deserialize)]
struct RepoList {
    repos: Vec<Repo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    id: Option<String>,
    path: PathBuf,
    display_name: String,
    #[serde(default)]
    symlink_paths: Vec<String>,
    kind: Option<ProjectKind>,
    connection_id: Option<String>,
    execution_host_id: Option<String>,
}

impl Repo {
    fn remote(&self) -> bool {
        self.connection_id.is_some()
            || self
                .execution_host_id
                .as_deref()
                .is_some_and(|id| id != "local")
    }
    fn local(self) -> io::Result<(Project, Vec<String>)> {
        if !self.path.is_absolute() {
            return Err(invalid("Exported paths must be absolute"));
        }
        let mut project = Project::from_path(&self.path, self.kind.unwrap_or(ProjectKind::Git))
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", self.path.display())))?;
        if !self.display_name.trim().is_empty() {
            project.name = self.display_name;
        }
        Ok((project, self.symlink_paths))
    }
}

pub(super) fn register_import(
    catalog: &mut crate::Catalog,
    project: Project,
    links: &[String],
) -> io::Result<Project> {
    let new = project.kind == ProjectKind::Git
        && !catalog.projects.iter().any(|p| p.path == project.path);
    let project = register(&mut catalog.projects, project)?;
    if new && !links.is_empty() {
        let names: std::collections::BTreeSet<_> = links
            .iter()
            .take(100)
            .filter_map(|v| crate::index::scoped::normalized(v))
            .collect();
        if !names.is_empty() {
            catalog
                .repo_settings
                .entry(project.path.clone())
                .or_default()
                .settings
                .symlink_paths = names.into_iter().collect();
        }
    }
    Ok(project)
}

#[derive(Default, Serialize)]
pub struct ImportReport {
    pub added: usize,
    pub existing: usize,
    pub remote: usize,
}

impl Store {
    /// Import local entries from the original desktop's `orca repo list --environment local --json`.
    pub fn import_repos(&self, input: impl io::Read) -> io::Result<ImportReport> {
        let export: Export = serde_json::from_reader(input)?;
        if !export.ok {
            return Err(invalid("Expected a successful Orca repo list export"));
        }
        let mut local = Vec::new();
        let mut report = ImportReport::default();
        for repo in export.result.repos {
            if repo.remote() {
                report.remote += 1;
                continue;
            }
            local.push(repo.local()?);
        }
        self.change_catalog(|catalog| {
            let before = catalog.projects.len();
            let total = local.len();
            for (project, links) in local {
                register_import(catalog, project, &links)?;
            }
            report.added = catalog.projects.len() - before;
            report.existing = total - report.added;
            Ok(report)
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    schema_version: u32,
    repos: Vec<Repo>,
    #[serde(default)]
    folder_workspaces: Vec<Folder>,
    #[serde(default)]
    worktree_meta: std::collections::BTreeMap<String, Meta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    #[serde(default)]
    is_archived: bool,
    host_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Folder {
    name: String,
    folder_path: PathBuf,
    connection_id: Option<String>,
    execution_host_id: Option<String>,
    #[serde(default)]
    is_archived: bool,
}

#[derive(Default, Serialize)]
pub struct ProfileReport {
    pub projects: ImportReport,
    pub missing_paths: usize,
    pub archived_worktrees: usize,
    pub skipped_archived_folders: usize,
}

impl Store {
    pub fn import_profile(&self, input: impl io::Read) -> io::Result<ProfileReport> {
        use std::{collections::BTreeMap, io::Read};
        let mut data = Vec::new();
        const MAX: usize = 128 * 1024 * 1024;
        input.take(MAX as u64 + 1).read_to_end(&mut data)?;
        if data.len() > MAX {
            return Err(invalid("Profile exceeds the 128 MiB import limit"));
        }
        let profile: Profile = serde_json::from_slice(&data)?;
        if profile.schema_version == 0 {
            return Err(invalid("Expected an upstream Orca profile"));
        }
        let mut report = ProfileReport::default();
        let mut rows = profile.repos;
        for f in profile.folder_workspaces {
            if f.is_archived {
                report.skipped_archived_folders += 1;
                continue;
            }
            rows.push(Repo {
                id: None,
                path: f.folder_path,
                display_name: f.name,
                symlink_paths: Vec::new(),
                kind: Some(ProjectKind::Folder),
                connection_id: f.connection_id,
                execution_host_id: f.execution_host_id,
            });
        }
        let mut projects = Vec::new();
        let mut repo_ids = BTreeMap::new();
        for row in rows {
            if row.remote() {
                report.projects.remote += 1;
                continue;
            }
            if !row.path.is_absolute() {
                return Err(invalid("Profile contains a relative local path"));
            }
            if !row.path.try_exists()? {
                report.missing_paths += 1;
                continue;
            }
            let id = row.id.clone();
            let (p, links) = row.local()?;
            if let Some(id) = id
                && repo_ids
                    .insert(id, p.clone())
                    .as_ref()
                    .is_some_and(|prior| prior != &p)
            {
                return Err(invalid("Conflicting project IDs in the upstream profile"));
            }
            projects.push((p, links));
        }
        let mut archived = Vec::new();
        let mut scans = BTreeMap::new();
        for (key, meta) in profile.worktree_meta {
            if !meta.is_archived || meta.host_id.as_deref().is_some_and(|id| id != "local") {
                continue;
            }
            let Some((repo, path)) = key.strip_prefix("local|").unwrap_or(&key).split_once("::")
            else {
                continue;
            };
            let Some(p) = repo_ids.get(repo) else {
                continue;
            };
            if p.kind != ProjectKind::Git {
                continue;
            }
            let paths = match scans.entry(p.path.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => e.insert(crate::workspaces(p)?),
            };
            if let Some(w) = paths
                .iter()
                .find(|w| !w.is_main && w.path == std::path::Path::new(path))
            {
                archived.push((p.path.clone(), w.path.clone()));
            }
        }
        self.change_catalog(|c| {
            let before = c.projects.len();
            let total = projects.len();
            for (p, links) in projects {
                register_import(c, p, &links)?;
            }
            report.projects.added = c.projects.len() - before;
            report.projects.existing = total - report.projects.added;
            for (p, w) in archived {
                report.archived_worktrees +=
                    usize::from(c.archived.entry(p).or_default().insert(w));
            }
            Ok(report)
        })
    }
}
