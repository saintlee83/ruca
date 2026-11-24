use crate::{Project, ProjectKind, Store, git, invalid, project_index};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_command: Option<String>,
    pub base_ref: Option<String>,
    pub sparse_presets: BTreeMap<String, Vec<String>>,
}
pub(super) fn resolve_base(project: &Project, name: &str) -> io::Result<String> {
    if project.kind != ProjectKind::Git
        || name.is_empty()
        || name.starts_with('-')
        || name.len() > 1024
    {
        return Err(invalid("Expected a Git branch, tag or commit"));
    }
    git::checked(
        git::git(&project.path)
            .args(["check-ref-format", "--allow-onelevel", name])
            .output()?,
    )
    .map_err(|_| invalid("Invalid Git ref name"))?;
    let out = git::checked(
        git::git(&project.path)
            .args([
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ])
            .output()?,
    )?;
    Ok(git::git_line(&out)?.to_owned())
}

impl Store {
    pub fn repo_settings(&self, path: &Path) -> io::Result<Settings> {
        let c = self.catalog()?;
        let p = &c.projects[project_index(&c.projects, path)?];
        if p.kind != ProjectKind::Git {
            return Err(invalid("Select a registered Git project"));
        }
        Ok(c.repo_settings.get(&p.path).cloned().unwrap_or_default())
    }

    pub fn prepare_worktree_base(
        &self,
        repo: &Path,
        base: Option<&str>,
        remote: Option<&str>,
    ) -> io::Result<(String, String)> {
        let project = self.get(repo)?;
        let settings = self.repo_settings(&project.path)?;
        let name = if let Some(remote) = remote {
            let branch = base.ok_or_else(|| invalid("Choose the remote branch to fetch"))?;
            crate::index::remote::fetch_base(self.profile_dir(), &project.path, remote, branch)?
        } else {
            base.or(settings.base_ref.as_deref())
                .unwrap_or("HEAD")
                .to_owned()
        };
        let commit = resolve_base(&project, &name)?;
        Ok((name, commit))
    }
    pub fn set_base(&self, path: &Path, name: Option<&str>) -> io::Result<Settings> {
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, path)?];
            if p.kind != ProjectKind::Git {
                return Err(invalid("Select a registered Git project"));
            }
            if let Some(name) = name {
                resolve_base(p, name)?;
            }
            let settings = c.repo_settings.entry(p.path.clone()).or_default();
            settings.base_ref = name.map(String::from);
            Ok(settings.clone())
        })
    }
    pub fn sparse_preset(
        &self,
        path: &Path,
        name: &str,
        dirs: Option<&[String]>,
    ) -> io::Result<Settings> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(invalid("Expected a preset name of 1 to 80 characters"));
        }
        let dirs = dirs
            .map(|dirs| {
                let mut normalized = Vec::new();
                if dirs.len() > 512 {
                    return Err(invalid("At most 512 sparse directories are supported"));
                }
                for raw in dirs {
                    let entry = raw.trim().replace('\\', "/");
                    let path = entry.trim_end_matches('/');
                    if path.is_empty()
                        || path.len() > 4096
                        || entry.starts_with('/')
                        || path.starts_with('-')
                        || path.contains(':')
                        || path.chars().any(char::is_control)
                        || path.split('/').any(|s| {
                            s.is_empty() || s == "." || s == ".." || s.eq_ignore_ascii_case(".git")
                        })
                    {
                        return Err(invalid("Expected a repository-relative directory"));
                    }
                    if !normalized.iter().any(|s| s == path) {
                        normalized.push(path.to_owned());
                    }
                }
                if normalized.is_empty() {
                    return Err(invalid("Select at least one sparse directory"));
                }
                Ok(normalized)
            })
            .transpose()?;
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, path)?];
            if p.kind != ProjectKind::Git {
                return Err(invalid("Select a registered Git project"));
            }
            let settings = c.repo_settings.entry(p.path.clone()).or_default();
            match dirs {
                Some(list) => {
                    settings.sparse_presets.insert(name.to_owned(), list);
                }
                None => {
                    settings
                        .sparse_presets
                        .remove(name)
                        .ok_or_else(|| invalid("Unknown preset"))?;
                }
            }
            Ok(settings.clone())
        })
    }
    pub fn reorder_projects(&self, paths: &[PathBuf]) -> io::Result<Vec<Project>> {
        self.update(|projects| {
            let indices: Vec<_> = paths
                .iter()
                .map(|p| project_index(projects, p))
                .collect::<io::Result<_>>()?;
            if indices.len() != projects.len()
                || indices.iter().collect::<BTreeSet<_>>().len() != projects.len()
            {
                return Err(invalid("Specify each registered project exactly once"));
            }
            *projects = indices.into_iter().map(|i| projects[i].clone()).collect();
            Ok(projects.clone())
        })
    }
    pub fn search_repo_refs(
        &self,
        path: &Path,
        query: &str,
        limit: usize,
        remote: bool,
    ) -> io::Result<Vec<String>> {
        let p = self.get(path)?;
        if p.kind != ProjectKind::Git || !(1..=1000).contains(&limit) {
            return Err(invalid(
                "Select a registered Git repository and a limit of 1 to 1000",
            ));
        }
        let mut command = git::git(&p.path);
        command.args(["for-each-ref", "--format=%(refname)"]);
        if remote {
            command.arg("refs/remotes/");
        } else {
            command.args(["refs/heads/", "refs/remotes/", "refs/tags/"]);
        }
        let out = git::checked(command.output()?)?;
        let text = std::str::from_utf8(&out).map_err(io::Error::other)?;
        let needle = query.to_lowercase();
        Ok(text
            .lines()
            .filter(|s| s.to_lowercase().contains(&needle))
            .take(limit)
            .map(String::from)
            .collect())
    }
}
