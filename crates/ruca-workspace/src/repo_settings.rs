mod catalog;
use crate::{Project, ProjectKind, Store, git, index::remote::Online, invalid, project_index};
pub use catalog::CatalogTarget;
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symlink_paths: Vec<String>,
    /// Where new worktrees go instead of the place they share with those of other projects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_folder: Option<PathBuf>,
}
impl Settings {
    /// Where a new worktree starts when `base` or nothing is asked for.
    pub(crate) fn start<'a>(&'a self, base: Option<&'a str>) -> &'a str {
        base.or(self.base_ref.as_deref()).unwrap_or("HEAD")
    }
}
/// Disk-only additions keep the original owner settings output and pre-existing profiles compatible.
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct StoredSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) location: Option<crate::reconnect::Location>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hidden_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cleanup: Option<crate::cleanup_policy::Override>,
    #[serde(flatten)]
    pub(super) settings: Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) formatter: Option<crate::formatter::Formatter>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    preset_metadata: BTreeMap<String, PresetMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sharing_registration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) project_group_order: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) shared_issue_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    agents_ask_trust: bool,
    /// Every folder the project's own `worktree_folder` ever led to.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) worktree_roots: BTreeSet<PathBuf>,
}
#[derive(Clone, Serialize, Deserialize)]
struct PresetMetadata {
    id: String,
    #[serde(rename = "createdAt")]
    created: u64,
    #[serde(rename = "updatedAt")]
    updated: u64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SparsePreset {
    #[serde(flatten)]
    metadata: PresetMetadata,
    repo_id: String,
    pub name: String,
    directories: Vec<String>,
}

fn legacy_metadata(project: &Project, name: &str) -> PresetMetadata {
    use sha2::{Digest, Sha256};
    let digest =
        Sha256::digest(format!("ruca-sparse-preset\0{}\0{name}", project.runtime_id()).as_bytes());
    let id = uuid::Builder::from_custom_bytes(digest[..16].try_into().expect("SHA-256 digest"))
        .into_uuid();
    PresetMetadata {
        id: id.to_string(),
        created: 0,
        updated: 0,
    }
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
    let out = git::git(&project.path)
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ])
        .output()?;
    // All Git says of a name it does not know, or of HEAD before the first commit.
    if out.stderr.trim_ascii() == b"fatal: Needed a single revision" {
        return Err(invalid(if name == "HEAD" && project.is_bare() {
            // It can have commits on other branches, and nobody commits in it.
            "The HEAD of this bare repository names a branch without a commit. Choose another base."
                .to_owned()
        } else if name == "HEAD" {
            "This repository has no commit yet. Make its first commit, then try again.".to_owned()
        } else {
            format!("No branch, tag or commit is named {name}")
        }));
    }
    Ok(git::git_line(&git::checked(out)?)?.to_owned())
}

fn preset_name(name: &str) -> io::Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(invalid("Expected a preset name of 1 to 80 characters"));
    }
    Ok(name)
}

fn preset_directories(dirs: &[String]) -> io::Result<Vec<String>> {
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
                s.is_empty() || s == "." || s == ".." || crate::spelling::is_git(s.as_ref())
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
}

impl StoredSettings {
    fn record(&self, project: &Project, name: &str, directories: &[String]) -> SparsePreset {
        SparsePreset {
            metadata: self
                .preset_metadata
                .get(name)
                .cloned()
                .unwrap_or_else(|| legacy_metadata(project, name)),
            repo_id: project.runtime_id(),
            name: name.into(),
            directories: directories.to_vec(),
        }
    }

    fn save_preset(
        &mut self,
        project: &Project,
        old_name: Option<&str>,
        name: &str,
        directories: Vec<String>,
    ) -> io::Result<SparsePreset> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis() as u64;
        let mut metadata = match old_name {
            Some(old) => {
                self.settings.sparse_presets.remove(old);
                self.preset_metadata
                    .remove(old)
                    .unwrap_or_else(|| legacy_metadata(project, old))
            }
            None => PresetMetadata {
                id: uuid::Uuid::new_v4().to_string(),
                created: now,
                updated: now,
            },
        };
        metadata.updated = now.max(metadata.updated);
        self.preset_metadata.insert(name.into(), metadata.clone());
        self.settings
            .sparse_presets
            .insert(name.into(), directories.clone());
        Ok(SparsePreset {
            metadata,
            repo_id: project.runtime_id(),
            name: name.into(),
            directories,
        })
    }

    fn name_for_id(&self, project: &Project, id: &str) -> Option<String> {
        self.settings
            .sparse_presets
            .keys()
            .find(|name| {
                self.preset_metadata
                    .get(*name)
                    .map_or_else(|| legacy_metadata(project, name).id == id, |m| m.id == id)
            })
            .cloned()
    }
}

impl Store {
    pub fn repo_settings(&self, path: &Path) -> io::Result<Settings> {
        let c = self.catalog()?;
        let p = &c.projects[project_index(&c.projects, path)?];
        if p.kind != ProjectKind::Git {
            return Err(invalid("Select a registered Git project"));
        }
        Ok(c.repo_settings
            .get(&p.path)
            .map(|s| s.settings.clone())
            .unwrap_or_default())
    }

    /// Orca's Let agents ask: the project's folders are not marked as trusted for agents.
    pub fn agents_ask_trust(&self, path: &Path) -> io::Result<bool> {
        let c = self.catalog()?;
        let p = &c.projects[project_index(&c.projects, path)?];
        Ok(c.repo_settings
            .get(&p.path)
            .is_some_and(|s| s.agents_ask_trust))
    }

    pub fn set_agents_ask_trust(&self, path: &Path, ask: bool) -> io::Result<()> {
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, path)?];
            c.repo_settings
                .entry(p.path.clone())
                .or_default()
                .agents_ask_trust = ask;
            Ok(())
        })
    }

    pub(super) fn issue_override(&self, project: &Project) -> io::Result<(Option<String>, bool)> {
        let c = self.catalog()?;
        let p = &c.projects[project_index(&c.projects, &project.path)?];
        if p.kind != ProjectKind::Git {
            return Err(invalid("Choose a Git project"));
        }
        Ok(c.repo_settings
            .get(&p.path)
            .map(|s| (s.settings.issue_command.clone(), s.shared_issue_only))
            .unwrap_or_default())
    }

    /// Stamp a locally launched interactive terminal only at an exact, active registered root.
    pub fn terminal_registration(&self, cwd: &Path) -> io::Result<Option<String>> {
        let projects = self.list()?;
        if projects.is_empty() {
            return Ok(None);
        }
        let root = if projects.iter().any(|p| p.path == cwd) {
            cwd.to_owned()
        } else if projects.iter().any(|p| p.kind == ProjectKind::Git)
            && cwd
                .join(".git")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            git::primary_root(cwd.to_owned())?
        } else {
            return Ok(None);
        };
        let Some(project) = projects.iter().find(|p| p.path == root) else {
            return Ok(None);
        };
        if !self
            .workspaces(project, false)?
            .iter()
            .any(|w| w.path == cwd)
        {
            return Ok(None);
        }
        if let Some(id) = self.repo_settings_registration(project)? {
            return Ok(Some(id));
        }
        self.grant_repo_settings(project).map(Some)
    }

    /// Bind a host grant to this registration; removing the project also removes this marker.
    pub fn grant_repo_settings(&self, project: &Project) -> io::Result<String> {
        self.change_catalog(|c| {
            let current = c
                .projects
                .iter()
                .find(|p| p.path == project.path && p.kind == project.kind)
                .ok_or_else(|| invalid("Project is no longer registered"))?;
            if c.archived
                .get(&current.path)
                .is_some_and(|paths| paths.contains(&current.path))
            {
                return Err(invalid("Inactive project"));
            }
            Ok(c.repo_settings
                .entry(current.path.clone())
                .or_default()
                .sharing_registration
                .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
                .clone())
        })
    }
    pub fn repo_settings_grant_active(
        &self,
        project: &Project,
        registration: &str,
    ) -> io::Result<bool> {
        Ok(self.repo_settings_registration(project)?.as_deref() == Some(registration))
    }

    /// Keep this registration and the catalog's nested worktree boundaries stable during a file mutation.
    pub fn hold_repo_settings_grant(
        &self,
        project: &Project,
        registration: &str,
    ) -> io::Result<Option<std::fs::File>> {
        let guard = self.catalog_lock()?;
        crate::reach::lock_catalog(&guard, true)?;
        Ok(self
            .repo_settings_grant_active(project, registration)?
            .then_some(guard))
    }

    /// Read the existing sharing generation without granting access or updating the catalog.
    pub fn repo_settings_registration(&self, project: &Project) -> io::Result<Option<String>> {
        let c = self.catalog()?;
        if !c
            .projects
            .iter()
            .any(|p| p.path == project.path && p.kind == project.kind)
            || c.archived
                .get(&project.path)
                .is_some_and(|paths| paths.contains(&project.path))
        {
            return Ok(None);
        }
        Ok(c.repo_settings
            .get(&project.path)
            .and_then(|s| s.sharing_registration.clone()))
    }

    pub fn sparse_preset_records(&self, project: &Project) -> io::Result<Vec<SparsePreset>> {
        let c = self.catalog()?;
        let current = &c.projects[project_index(&c.projects, &project.path)?];
        let Some(stored) = c.repo_settings.get(&current.path) else {
            return Ok(Vec::new());
        };
        Ok(stored
            .settings
            .sparse_presets
            .iter()
            .map(|(name, dirs)| stored.record(current, name, dirs))
            .collect())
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
            crate::index::remote::fetch_base(
                self.profile_dir(),
                &project.path,
                remote,
                branch,
                None,
                &Online::of_command(),
            )?
        } else {
            base.or(settings.base_ref.as_deref())
                .unwrap_or("HEAD")
                .to_owned()
        };
        let commit = resolve_base(&project, &name)?;
        Ok((name, commit))
    }
    /// With a `limit` the fetch is hidden: it asks nothing and is stopped past it. `online` can stop
    /// it before, with an error of the kind `Interrupted`.
    pub fn refresh_worktree_base(
        &self,
        repo: &Path,
        requested: Option<&str>,
        limit: Option<std::time::Duration>,
        online: &Online,
    ) -> io::Result<crate::index::remote::Refreshed> {
        let project = self.get(repo)?;
        let refresh = |base: &str| {
            crate::index::remote::refresh_base(self.profile_dir(), &project, base, limit, online)
        };
        if project.kind != ProjectKind::Git {
            return Err(invalid("Choose a registered Git repository"));
        }
        if let Some(base) = requested {
            return refresh(base);
        }
        if let Some(base) = self.repo_settings(&project.path)?.base_ref {
            match refresh(&base) {
                Err(error) if error.kind() != io::ErrorKind::Interrupted => {}
                done => return done,
            }
        }
        let base = if resolve_base(&project, "refs/remotes/origin/HEAD").is_ok() {
            "refs/remotes/origin/HEAD"
        } else {
            "HEAD"
        };
        refresh(base)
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
            settings.settings.base_ref = name.map(String::from);
            Ok(settings.settings.clone())
        })
    }
    pub fn sparse_preset(
        &self,
        path: &Path,
        name: &str,
        dirs: Option<&[String]>,
    ) -> io::Result<Settings> {
        let name = preset_name(name)?;
        let dirs = dirs.map(preset_directories).transpose()?;
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, path)?];
            if p.kind != ProjectKind::Git {
                return Err(invalid("Select a registered Git project"));
            }
            let settings = c.repo_settings.entry(p.path.clone()).or_default();
            match dirs {
                Some(list) => {
                    let old = settings
                        .settings
                        .sparse_presets
                        .contains_key(name)
                        .then_some(name);
                    settings.save_preset(p, old, name, list)?;
                }
                None => {
                    settings
                        .settings
                        .sparse_presets
                        .remove(name)
                        .ok_or_else(|| invalid("Unknown preset"))?;
                    settings.preset_metadata.remove(name);
                }
            }
            Ok(settings.settings.clone())
        })
    }
    // Read the grant and change the setting under the same catalog lock. A new project at the
    // same path must never inherit an earlier registration's write access.
    pub(super) fn edit_shared_settings<T>(
        &self,
        project: &Project,
        registration: &str,
        edit: impl FnOnce(&mut StoredSettings) -> io::Result<T>,
    ) -> io::Result<T> {
        self.change_catalog(|c| {
            if !c
                .projects
                .iter()
                .any(|p| p.path == project.path && p.kind == ProjectKind::Git)
                || c.archived
                    .get(&project.path)
                    .is_some_and(|paths| paths.contains(&project.path))
            {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            let settings = c
                .repo_settings
                .get_mut(&project.path)
                .filter(|s| s.sharing_registration.as_deref() == Some(registration))
                .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
            edit(settings)
        })
    }
    pub fn set_shared_base(
        &self,
        project: &Project,
        registration: &str,
        verified_ref: &str,
    ) -> io::Result<()> {
        self.edit_shared_settings(project, registration, |settings| {
            settings.settings.base_ref = Some(verified_ref.to_owned());
            Ok(())
        })
    }
    pub fn save_shared_sparse_preset(
        &self,
        project: &Project,
        registration: &str,
        id: Option<&str>,
        name: &str,
        dirs: &[String],
    ) -> io::Result<SparsePreset> {
        let name = preset_name(name)?;
        let dirs = preset_directories(dirs)?;
        self.edit_shared_settings(project, registration, |settings| {
            let old = id
                .map(|id| {
                    settings
                        .name_for_id(project, id)
                        .ok_or_else(|| invalid("Unknown preset ID"))
                })
                .transpose()?;
            if let Some(existing) = settings.settings.sparse_presets.get(name) {
                if (old.is_none() || old.as_deref() == Some(name)) && *existing == dirs {
                    return Ok(settings.record(project, name, existing));
                }
                if old.as_deref() != Some(name) {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "A preset already uses that name",
                    ));
                }
            }
            if old.is_none() && settings.settings.sparse_presets.len() >= 512 {
                return Err(invalid("Too many sparse presets"));
            }
            settings.save_preset(project, old.as_deref(), name, dirs)
        })
    }
    pub fn remove_shared_sparse_preset(
        &self,
        project: &Project,
        registration: &str,
        id: &str,
    ) -> io::Result<()> {
        self.edit_shared_settings(project, registration, |settings| {
            if let Some(name) = settings.name_for_id(project, id) {
                settings.settings.sparse_presets.remove(&name);
                settings.preset_metadata.remove(&name);
            }
            Ok(())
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
