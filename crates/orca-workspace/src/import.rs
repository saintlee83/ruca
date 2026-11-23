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
    path: PathBuf,
    display_name: String,
    kind: Option<ProjectKind>,
    connection_id: Option<String>,
    execution_host_id: Option<String>,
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
            if repo.connection_id.is_some()
                || repo
                    .execution_host_id
                    .as_deref()
                    .is_some_and(|id| id != "local")
            {
                report.remote += 1;
                continue;
            }
            if !repo.path.is_absolute() {
                return Err(invalid("Exported paths must be absolute"));
            }
            let mut project = Project::from_path(&repo.path, repo.kind.unwrap_or(ProjectKind::Git))
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", repo.path.display())))?;
            if !repo.display_name.trim().is_empty() {
                project.name = repo.display_name;
            }
            local.push(project);
        }
        self.update(|catalog| {
            let before = catalog.len();
            let total = local.len();
            for project in local {
                register(catalog, project)?;
            }
            report.added = catalog.len() - before;
            report.existing = total - report.added;
            Ok(report)
        })
    }
}
