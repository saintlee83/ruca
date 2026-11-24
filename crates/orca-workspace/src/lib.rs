pub mod accounts;
mod api;
mod changes;
mod environments;
pub mod file_metadata;
pub mod jira;
pub mod linear;
pub use environments::Environment;
mod git;
pub mod github;
pub mod gitlab;
mod import;
mod index;
pub use index::{
    BranchAction, GitInspect, SequenceOperation, change_branch, commit_staged, inspect_git,
    stage_paths,
};
pub mod plugin;
mod themes;
pub use themes::{Appearance, Theme, ThemePack};

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

pub use changes::{ChangeView, Changes, read_changes};
pub use git::{create_worktree, workspaces};
pub use import::{ImportReport, ProfileReport};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectKind {
    Git,
    Folder,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Project {
    pub path: PathBuf,
    pub name: String,
    pub kind: ProjectKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Workspace {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub is_main: bool,
}

#[derive(Clone, Debug)]
pub struct Store {
    directory: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u32,
    projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    archived: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    #[serde(default, skip_serializing_if = "Appearance::is_empty")]
    appearance: Appearance,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    environments: BTreeMap<String, Environment>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    accounts: BTreeMap<accounts::Service, accounts::Accounts>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

pub fn canonical_path(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    fs::canonicalize(path)
}

fn directory(path: &Path) -> io::Result<PathBuf> {
    if !fs::metadata(path)?.is_dir() {
        return Err(invalid(format!("Expected a directory: {}", path.display())));
    }
    canonical_path(path)
}

pub fn default_profile_dir() -> io::Result<PathBuf> {
    for key in ["RUCA_HOME", "ORCA_RUST_HOME"] {
        if let Some(path) = env::var_os(key) {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(invalid(format!("{key} must be an absolute directory")));
            }
            return Ok(path);
        }
    }
    let base =
        dirs::data_local_dir().ok_or_else(|| invalid("Set RUCA_HOME to an absolute directory"))?;
    let current = base.join("ruca");
    let legacy = base.join("orca-rust");
    if !current.try_exists()? && legacy.try_exists()? {
        return Ok(legacy);
    }
    Ok(current)
}

impl Store {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }

    pub fn profile_dir(&self) -> &Path {
        &self.directory
    }

    pub fn open_default() -> io::Result<Self> {
        Ok(Self::new(default_profile_dir()?))
    }

    pub fn list(&self) -> io::Result<Vec<Project>> {
        Ok(self.catalog()?.projects)
    }

    fn catalog(&self) -> io::Result<Catalog> {
        let file = match File::open(self.directory.join("projects.json")) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Catalog {
                    version: 1,
                    projects: vec![],
                    archived: BTreeMap::new(),
                    appearance: Appearance::default(),
                    environments: BTreeMap::new(),
                    accounts: BTreeMap::new(),
                });
            }
            Err(e) => return Err(e),
        };
        let catalog: Catalog = serde_json::from_reader(file)?;
        if catalog.version != 1 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Unsupported project catalog version",
            ));
        }
        Ok(catalog)
    }

    pub fn add(&self, path: &Path) -> io::Result<Project> {
        let path = directory(path)?;
        let project = match git::root(&path)? {
            Some(root) => Project::local(git::primary_root(root)?, ProjectKind::Git)?,
            None => Project::local(path, ProjectKind::Folder)?,
        };
        self.update(|projects| register(projects, project))
    }

    pub fn add_as(&self, path: &Path, kind: ProjectKind) -> io::Result<Project> {
        let project = Project::from_path(path, kind)?;
        self.update(|projects| register(projects, project))
    }

    /// An omitted destination uses a project-named directory in this fork's own profile.
    pub fn create_worktree(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
    ) -> io::Result<Workspace> {
        if let Some(path) = destination {
            return create_worktree(project, branch, path);
        }
        if project.kind != ProjectKind::Git {
            return Err(invalid("Worktree creation requires a Git project"));
        }
        let directory =
            self.directory
                .join("worktrees")
                .join(project.path.file_name().ok_or_else(|| {
                    invalid("A filesystem-root checkout needs an explicit destination")
                })?);
        let leaf = branch.replace('/', "-");
        if Path::new(&leaf).file_name() != Some(std::ffi::OsStr::new(&leaf)) {
            return Err(invalid(
                "Expected a branch name suitable for a worktree directory",
            ));
        }
        fs::create_dir_all(&directory)?;
        git::add_worktree(project, branch, &directory.join(leaf), true)
    }

    pub fn get(&self, path: &Path) -> io::Result<Project> {
        let projects = self.list()?;
        Ok(projects[project_index(&projects, path)?].clone())
    }

    pub fn remove(&self, path: &Path) -> io::Result<Project> {
        self.change_catalog(|catalog| {
            let index = project_index(&catalog.projects, path)?;
            let project = catalog.projects.remove(index);
            catalog.archived.remove(&project.path);
            for accounts in catalog.accounts.values_mut() {
                accounts.repositories.remove(&project.path);
            }
            Ok(project)
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut Vec<Project>) -> io::Result<T>) -> io::Result<T> {
        self.change_catalog(|catalog| change(&mut catalog.projects))
    }

    /// Logical archive, preserving the checkout, branch and working files.
    pub fn set_archived(
        &self,
        project: &Project,
        path: &Path,
        archived: bool,
    ) -> io::Result<Workspace> {
        let path = canonical_path(path)?;
        let row = workspaces(project)?
            .into_iter()
            .find(|w| w.path == path)
            .ok_or_else(|| invalid("Workspace does not belong to this project"))?;
        if row.is_main {
            return Err(invalid("The primary workspace must remain available"));
        }
        self.change_catalog(|catalog| {
            project_index(&catalog.projects, &project.path)?;
            if archived {
                catalog
                    .archived
                    .entry(project.path.clone())
                    .or_default()
                    .insert(path);
            } else if let Some(paths) = catalog.archived.get_mut(&project.path) {
                paths.remove(&path);
                if paths.is_empty() {
                    catalog.archived.remove(&project.path);
                }
            }
            Ok(row)
        })
    }

    pub fn workspaces(&self, project: &Project, archived: bool) -> io::Result<Vec<Workspace>> {
        let (active, hidden) = self.partition_workspaces(project)?;
        Ok(if archived { hidden } else { active })
    }

    pub fn partition_workspaces(
        &self,
        project: &Project,
    ) -> io::Result<(Vec<Workspace>, Vec<Workspace>)> {
        let catalog = self.catalog()?;
        let hidden = catalog.archived.get(&project.path);
        Ok(workspaces(project)?
            .into_iter()
            .partition(|w| !hidden.is_some_and(|paths| paths.contains(&w.path))))
    }

    fn change_catalog<T>(
        &self,
        change: impl FnOnce(&mut Catalog) -> io::Result<T>,
    ) -> io::Result<T> {
        fs::create_dir_all(&self.directory)?;
        // Lock a stable inode, since each commit replaces the catalog file.
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("projects.lock"))?;
        lock.lock()?;
        let mut catalog = self.catalog()?;
        let result = change(&mut catalog)?;
        let mut temp = NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer_pretty(&mut temp, &catalog)?;
        temp.as_file().sync_all()?;
        temp.persist(self.directory.join("projects.json"))?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(result)
    }
}

impl Project {
    fn from_path(path: &Path, kind: ProjectKind) -> io::Result<Self> {
        let path = directory(path)?;
        let path = match kind {
            ProjectKind::Git => git::primary_root(
                git::root(&path)?
                    .ok_or_else(|| invalid(format!("Not a Git checkout: {}", path.display())))?,
            )?,
            ProjectKind::Folder => path,
        };
        Self::local(path, kind)
    }

    fn local(path: PathBuf, kind: ProjectKind) -> io::Result<Self> {
        let full_path = path
            .to_str()
            .ok_or_else(|| invalid("Project paths must be valid UTF-8"))?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(full_path)
            .to_owned();
        Ok(Self { path, name, kind })
    }
}

fn project_index(projects: &[Project], selector: &Path) -> io::Result<usize> {
    let absolute = std::path::absolute(selector)?;
    let index_of = |path: &Path| projects.iter().position(|project| project.path == path);
    // A registered path may since have become a symlink to another registered project.
    if let Some(index) = index_of(&absolute) {
        return Ok(index);
    }
    if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name())
        && let Ok(parent) = canonical_path(parent)
        && let Some(index) = index_of(&parent.join(name))
    {
        return Ok(index);
    }
    match canonical_path(&absolute) {
        Ok(path) => {
            if let Some(index) = index_of(&path) {
                return Ok(index);
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Err(io::Error::new(
        ErrorKind::NotFound,
        format!("Project is not registered: {}", absolute.display()),
    ))
}

fn register(projects: &mut Vec<Project>, project: Project) -> io::Result<Project> {
    if let Some(old) = projects.iter().find(|p| p.path == project.path) {
        if old.kind != project.kind {
            return Err(invalid("Path already registered with another project kind"));
        }
        return Ok(old.clone());
    }
    projects.push(project.clone());
    Ok(project)
}
