pub mod accounts;
#[cfg(feature = "activity-stats")]
pub mod activity_stats;
pub mod agent_preferences;
mod api;
pub mod auto_name;
mod catalog_recovery;
pub use catalog_recovery::{CatalogBackup, CatalogTrouble, CatalogVersion, UNREADABLE_CATALOG};
mod changes;
pub mod cleanup_policy;
pub mod comparison;
pub mod composio;
pub mod diagnostics;
mod environments;
pub mod file_import;
pub mod file_metadata;
#[cfg(any(unix, windows))]
pub mod file_snapshots;
#[cfg(not(any(unix, windows)))]
#[path = "file_snapshots/absent.rs"]
pub mod file_snapshots;
pub mod folders;
pub mod jira;
pub mod linear;
pub use environments::{Environment, SshAddressMove};
mod git;
pub use git::adding::Watch;
pub mod git_draft;
pub mod github;
pub mod gitlab;
pub mod google;
mod import;
pub mod index;
pub mod interrupt;
pub mod migration;
pub mod slack;
pub mod spelling;
pub mod ssh_config;
pub use index::{
    BranchAction, GitInspect, SequenceOperation, change_branch, commit_staged, inspect_git,
    stage_paths,
};
pub mod formatter;
pub mod groups;
pub mod history_usage;
pub mod hook_inspection;
pub mod lineage;
pub mod local_base;
#[cfg(feature = "managed-skills")]
pub mod managed_skills;
pub mod manifest_tools;
pub mod own_skill;
pub mod plugin;
#[cfg(feature = "ports")]
pub mod ports;
pub mod program;
mod provision;
pub use provision::{
    CloneProgress, CloneTargetCheck, CloneTargetNames, INTERRUPTED, PreparedProject, rename_new,
};
#[cfg(unix)]
pub use provision::{rename_into, rename_out};
pub mod reach;
pub mod reconnect;
pub mod redact;
pub mod references;
pub mod repo_hooks;
pub mod repo_registration;
pub mod repo_settings;
pub mod retired_names;
mod setup_imports;
pub mod skill_copy;
mod themes;
pub mod web_picture;
pub mod workspace_meta;
mod worktree_folder;
pub mod worktree_order;
pub use themes::{Appearance, Theme, ThemePack};
pub use worktree_folder::{worktree_place, worktree_risk};

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

pub use changes::{ChangeView, Changes, read_changes, read_changes_against};
pub use git::{
    checkouts, create_worktree, git_folder, git_program, is_bare,
    missing::{Missing, Place},
    output_within, outside_repository, set_git_search_path, set_git_ssh_agent, workspaces,
};
pub use import::{ImportReport, ProfileReport};
pub use setup_imports::jsonc;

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

/// The worktrees of a project that nothing can be opened in.
#[derive(Default)]
pub struct LeftOut {
    /// Their path is not UTF-8, so the catalog and the clients cannot name it exactly.
    pub unnamed: Vec<PathBuf>,
    pub missing: Vec<Missing>,
}

#[derive(Clone, Debug)]
pub struct Store {
    directory: PathBuf,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    checkout_archives: lineage::archive::Records,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gitlab_recent_projects: Vec<gitlab::selected_item::RecentProject>,
    #[serde(
        default,
        skip_serializing_if = "agent_preferences::Preferences::is_empty"
    )]
    agent_preferences: agent_preferences::Preferences,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github_check_policy: Option<github::checks::refresh::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cleanup_rules: Option<cleanup_policy::Rules>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_create_parent: Option<PathBuf>,
    version: u32,
    projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    migrations: BTreeMap<String, migration::Receipt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    groups: BTreeMap<String, groups::Group>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    repo_settings: BTreeMap<PathBuf, repo_settings::StoredSettings>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    retired_worktree_names: BTreeMap<String, retired_names::Registry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    references: BTreeMap<PathBuf, BTreeMap<PathBuf, Vec<references::Reference>>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    metadata: BTreeMap<PathBuf, BTreeMap<PathBuf, workspace_meta::Metadata>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    worktree_lineage: BTreeMap<PathBuf, lineage::Registry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lineage_store_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected: Option<(PathBuf, PathBuf)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    archived: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    #[serde(default, skip_serializing_if = "Appearance::is_empty")]
    appearance: Appearance,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plugins_disabled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    environments: BTreeMap<String, Environment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    removed_ssh_targets: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ssh_labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ssh_grant_ids: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    folder_removal_ids: BTreeMap<PathBuf, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    folder_ids: BTreeMap<PathBuf, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    folder_creations: BTreeMap<PathBuf, folders::Creation>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    accounts: BTreeMap<accounts::Service, accounts::Accounts>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    linear_grant_ids: BTreeMap<String, uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gitlab_quota_grant: Option<uuid::Uuid>,
}

impl Catalog {
    fn remove_project(&mut self, index: usize) -> Project {
        let project = self.projects.remove(index);
        if project.kind == ProjectKind::Folder {
            let id = self.folder_id(&project);
            for registry in self.worktree_lineage.values_mut() {
                registry.folders.retain(|_, record| record.folder_id != id);
            }
        }
        self.folder_removal_ids.remove(&project.path);
        self.folder_ids.remove(&project.path);
        self.folder_creations.remove(&project.path);
        self.archived.remove(&project.path);
        self.checkout_archives.remove(&project.path);
        self.repo_settings.remove(&project.path);
        self.references.remove(&project.path);
        self.metadata.remove(&project.path);
        self.worktree_lineage.remove(&project.path);
        if self
            .selected
            .as_ref()
            .is_some_and(|(p, _)| p == &project.path)
        {
            self.selected = None;
        }
        for group in self.groups.values_mut() {
            group.projects.retain(|p| p != &project.path);
        }
        for accounts in self.accounts.values_mut() {
            accounts.repositories.remove(&project.path);
        }
        project
    }

    fn set_archived(&mut self, project: &Path, path: &Path, archived: bool) {
        if archived {
            if self.selected.as_ref() == Some(&(project.to_owned(), path.to_owned())) {
                self.selected = None;
            }
            self.archived
                .entry(project.to_owned())
                .or_default()
                .insert(path.to_owned());
        } else if let Some(paths) = self.archived.get_mut(project) {
            paths.remove(path);
            if paths.is_empty() {
                self.archived.remove(project);
            }
        }
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

/// Take `file`'s exclusive lock without waiting on a real holder. A child being spawned on any
/// thread briefly shares this process's open files, so a lock just released here can still look
/// held for a moment; that is retried for up to a second.
fn try_lock_settled(file: &fs::File) -> io::Result<()> {
    lock_within(file, false, std::time::Duration::from_secs(1))
}

fn lock_within(file: &fs::File, shared: bool, limit: std::time::Duration) -> io::Result<()> {
    let until = std::time::Instant::now() + limit;
    loop {
        let taken = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match taken {
            Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            result => return result.map_err(io::Error::from),
        }
    }
}

/// Extract the distribution from a WSL UNC prefix without touching its filesystem.
#[cfg(windows)]
pub fn wsl_unc_distro(path: &Path) -> Option<&std::ffi::OsStr> {
    use std::path::{Component, Prefix};
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    match prefix.kind() {
        Prefix::UNC(host, distro) | Prefix::VerbatimUNC(host, distro)
            if host.eq_ignore_ascii_case(std::ffi::OsStr::new("wsl.localhost"))
                || host.eq_ignore_ascii_case(std::ffi::OsStr::new("wsl$")) =>
        {
            Some(distro)
        }
        _ => None,
    }
}

pub fn canonical_path(path: &Path) -> io::Result<PathBuf> {
    #[cfg(windows)]
    return dunce::canonicalize(path);
    #[cfg(not(windows))]
    fs::canonicalize(path)
}

/// Match a previously canonicalized path to the workspace catalog's spelling
/// without resolving it again. Its original directory may have moved.
pub fn simplified_path(path: &Path) -> &Path {
    #[cfg(windows)]
    return dunce::simplified(path);
    #[cfg(not(windows))]
    path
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

/// The user's Downloads folder, or its usual place where the system names none.
pub fn downloads_dir() -> Option<PathBuf> {
    dirs::download_dir().or_else(|| Some(dirs::home_dir()?.join("Downloads")))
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

    /// Pin the current atomic catalog snapshot for one read-only, multi-worktree owner command.
    pub fn catalog_snapshot(&self) -> io::Result<File> {
        File::open(self.directory.join(catalog_recovery::FILE))
    }

    fn catalog(&self) -> io::Result<Catalog> {
        Ok(self.read_catalog()?.1)
    }

    pub fn add(&self, path: &Path) -> io::Result<Project> {
        self.add_new(path).map(|(project, _)| project)
    }

    /// The same, and whether the project was not in the list before.
    pub fn add_new(&self, path: &Path) -> io::Result<(Project, bool)> {
        let path = directory(path)?;
        let project = match git::project_root(&path)? {
            Some(root) => Project::local(root, ProjectKind::Git)?,
            None => Project::local(path, ProjectKind::Folder)?,
        };
        let location = reconnect::Location::capture(&project).ok();
        self.change_catalog_if(|c| {
            let known = c.projects.len();
            let project = c.register(project)?;
            let new = c.projects.len() > known;
            if new && let Some(location) = location {
                c.remember_directory(&project, location);
            }
            Ok(((project, new), new))
        })
    }

    pub fn add_as(&self, path: &Path, kind: ProjectKind) -> io::Result<Project> {
        let project = Project::from_path(path, kind)?;
        let location = reconnect::Location::capture(&project).ok();
        self.change_catalog(|c| {
            let known = c.projects.len();
            let project = c.register(project)?;
            if c.projects.len() > known
                && let Some(location) = location
            {
                c.remember_directory(&project, location);
            }
            Ok(project)
        })
    }

    /// An omitted destination uses a project-named directory in this fork's own profile.
    pub fn create_worktree(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
    ) -> io::Result<Workspace> {
        self.create_worktree_with(project, branch, destination, None, None)
    }

    pub fn create_worktree_with(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
        base: Option<&str>,
        preset: Option<&str>,
    ) -> io::Result<Workspace> {
        self.create_worktree_parented(project, branch, destination, base, preset, None)
    }

    pub fn create_worktree_parented(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
        base: Option<&str>,
        preset: Option<&str>,
        parent: Option<&lineage::CreateParent>,
    ) -> io::Result<Workspace> {
        self.add_worktree(
            project,
            branch,
            destination,
            base,
            preset,
            parent,
            false,
            Some(&Watch {
                stop: &INTERRUPTED,
                progress: &|_| (),
                written: &|| (),
            }),
        )
    }

    /// Orca's Existing branch: a worktree that checks out a local branch the repository
    /// already has, instead of a new one.
    pub fn create_worktree_on_branch(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
        preset: Option<&str>,
    ) -> io::Result<Workspace> {
        self.add_worktree(project, branch, destination, None, preset, None, true, None)
    }

    /// [`Self::create_worktree_on_branch`] for an `existing` branch, and else
    /// [`Self::create_worktree_with`], with `watch` to follow its files.
    #[allow(clippy::too_many_arguments)]
    pub fn create_worktree_watched(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
        base: Option<&str>,
        preset: Option<&str>,
        existing: bool,
        watch: &Watch<'_>,
    ) -> io::Result<Workspace> {
        self.add_worktree(
            project,
            branch,
            destination,
            base,
            preset,
            None,
            existing,
            Some(watch),
        )
    }

    /// Where a new worktree goes when no destination is chosen, unless that name is taken: in
    /// the project's own folder, or without one in this profile.
    pub fn default_worktree_path(&self, project: &Path, branch: &str) -> io::Result<PathBuf> {
        let directory = match self.repo_settings(project)?.worktree_folder {
            Some(folder) => worktree_place(project, &folder)?,
            None => self
                .directory
                .join("worktrees")
                .join(git::folder_name(project).ok_or_else(|| {
                    invalid("A filesystem-root checkout needs an explicit destination")
                })?),
        };
        let leaf = branch.replace('/', "-");
        if Path::new(&leaf).file_name() != Some(std::ffi::OsStr::new(&leaf)) {
            return Err(invalid(
                "Expected a branch name suitable for a worktree directory",
            ));
        }
        Ok(directory.join(leaf))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_worktree(
        &self,
        project: &Project,
        branch: &str,
        destination: Option<&Path>,
        base: Option<&str>,
        preset: Option<&str>,
        parent: Option<&lineage::CreateParent>,
        existing: bool,
        watch: Option<&Watch<'_>>,
    ) -> io::Result<Workspace> {
        let settings = self.repo_settings(&project.path)?;
        let dirs = preset
            .map(|name| {
                settings
                    .sparse_presets
                    .get(name)
                    .ok_or_else(|| invalid("Unknown sparse preset"))
            })
            .transpose()?;
        if dirs.is_some() && project.is_bare() && git::adding::version(&project.path)? < (2, 36) {
            // It would take every worktree for a bare one from then on.
            return Err(invalid(
                "A sparse preset for a bare repository needs Git 2.36 or newer. With an older Git its other worktrees would stop working.",
            ));
        }
        let files = git::adding::Files {
            dirs: dirs.map(Vec::as_slice),
            watch,
            terminal: watch.is_some_and(|watch| std::ptr::eq(watch.stop, &INTERRUPTED))
                && interrupt::at_terminal(),
        };
        let base = if existing {
            git::Start::Existing
        } else {
            git::Start::New(settings.start(base))
        };
        let workspace = if let Some(path) = destination {
            git::add_worktree(
                self.profile_dir(),
                project,
                branch,
                path,
                false,
                base,
                parent,
                files,
            )?
        } else {
            if project.kind != ProjectKind::Git {
                return Err(invalid("Worktree creation requires a Git project"));
            }
            let mut path = self.default_worktree_path(&project.path, branch)?;
            match self.own_worktree_root(project)? {
                Some(root) => path = root.join(path.file_name().expect("a worktree name")),
                None => fs::create_dir_all(path.parent().expect("a directory for worktrees"))?,
            }
            git::add_worktree(
                self.profile_dir(),
                project,
                branch,
                &path,
                true,
                base,
                parent,
                files,
            )?
        };
        if let Some(dirs) = dirs {
            let set = (|| {
                let _mutation = index::activity::begin_in(self.profile_dir(), &workspace.path)?;
                git::adding::sparse(&workspace.path, dirs)
            })();
            if let Err(e) = set {
                return Err(io::Error::other(
                    match git::take_back(project, &workspace, existing) {
                        Ok(stays) => {
                            // Also forgotten by the next creation at this path.
                            let _ = self.forget_previous(project, &workspace.path);
                            let branch = if stays {
                                format!(
                                    ", but its branch {branch} stays because it changed or is in use"
                                )
                            } else {
                                String::new()
                            };
                            format!(
                                "Sparse checkout failed, so the new worktree was removed{branch}: {e}"
                            )
                        }
                        Err(kept) => format!(
                            "Worktree created at {} but sparse checkout failed: {e}. It could not be removed: {kept}",
                            workspace.path.display()
                        ),
                    },
                ));
            }
        }
        Ok(workspace)
    }

    pub fn get(&self, path: &Path) -> io::Result<Project> {
        let projects = self.list()?;
        Ok(projects[project_index(&projects, path)?].clone())
    }

    pub fn remove(&self, path: &Path) -> io::Result<Project> {
        self.change_catalog(|catalog| {
            let index = project_index(&catalog.projects, path)?;
            Ok(catalog.remove_project(index))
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
        reach::answers(path)?;
        let path = canonical_path(path)?;
        let row = workspaces(project)?
            .into_iter()
            .find(|w| w.path == path)
            .ok_or_else(|| invalid("Workspace does not belong to this project"))?;
        if row.is_main && project.kind == ProjectKind::Git {
            return Err(invalid("The primary workspace must remain available"));
        }
        self.change_catalog(|catalog| {
            project_index(&catalog.projects, &project.path)?;
            catalog.set_archived(&project.path, &path, archived);
            if project.kind == ProjectKind::Folder {
                catalog
                    .metadata
                    .entry(project.path.clone())
                    .or_default()
                    .entry(path)
                    .or_default()
                    .folder
                    .touch()?;
            }
            Ok(row)
        })
    }

    /// The archived workspaces of every project.
    pub fn archived_paths(&self) -> io::Result<BTreeSet<PathBuf>> {
        Ok(self.catalog()?.archived.into_values().flatten().collect())
    }

    pub fn workspaces(&self, project: &Project, archived: bool) -> io::Result<Vec<Workspace>> {
        let (active, hidden) = self.partition_workspaces(project)?;
        Ok(if archived { hidden } else { active })
    }

    /// The active workspaces, the archived ones, and what is no workspace.
    pub fn checkouts(
        &self,
        project: &Project,
    ) -> io::Result<(Vec<Workspace>, Vec<Workspace>, LeftOut)> {
        let (rows, unnamed, absent) = checkouts(project)?;
        let (active, hidden) = Self::partition_rows(&self.catalog()?, project, rows);
        let mut missing = vec![];
        if absent {
            missing = git::missing::missing(project)?;
            // Ruca itself took away the folder of these, and can put it back. If that cannot be
            // read, they are listed, and to drop one is refused with the reason.
            let returning = git::missing::returning(self, project).unwrap_or_default();
            missing.retain(|row| {
                let path = &row.workspace.path;
                // One that cannot be looked at can still be there.
                !returning.contains(path) && matches!(path.join(".git").try_exists(), Ok(false))
            });
        }
        Ok((active, hidden, LeftOut { unnamed, missing }))
    }

    pub fn partition_workspaces(
        &self,
        project: &Project,
    ) -> io::Result<(Vec<Workspace>, Vec<Workspace>)> {
        Self::partition_catalog_workspaces(&self.catalog()?, project)
    }

    /// Active rows and user annotations from the same committed catalog snapshot.
    pub fn active_workspace_metadata(
        &self,
        project: &Project,
    ) -> io::Result<Vec<(Workspace, workspace_meta::Metadata)>> {
        Ok(self
            .listed_workspace_metadata(project, false)?
            .into_iter()
            .map(|(workspace, metadata, _)| (workspace, metadata))
            .collect())
    }

    /// Read local checkouts, annotations and logical archive flags from the same catalog snapshot.
    pub fn listed_workspace_metadata(
        &self,
        project: &Project,
        include_archived: bool,
    ) -> io::Result<Vec<(Workspace, workspace_meta::Metadata, bool)>> {
        let mut catalog = self.catalog()?;
        let (active, hidden) = Self::partition_catalog_workspaces(&catalog, project)?;
        let mut metadata = catalog.metadata.remove(&project.path).unwrap_or_default();
        let bindings = catalog.worktree_lineage.get(&project.path).map(|registry| {
            (
                registry,
                registry.current_ids(&project.path, active.iter().chain(&hidden).map(|w| &w.path)),
            )
        });
        Ok(active
            .into_iter()
            .map(|w| (w, false))
            .chain(
                hidden
                    .into_iter()
                    .filter(|_| include_archived)
                    .map(|w| (w, true)),
            )
            .map(|(w, hidden)| {
                let mut annotation = metadata.remove(&w.path).unwrap_or_default();
                if let Some((registry, ids)) = &bindings {
                    registry.annotate(ids, &w.path, &mut annotation);
                }
                (w, annotation, hidden)
            })
            .collect())
    }

    fn partition_catalog_workspaces(
        catalog: &Catalog,
        project: &Project,
    ) -> io::Result<(Vec<Workspace>, Vec<Workspace>)> {
        Ok(Self::partition_rows(catalog, project, workspaces(project)?))
    }

    fn partition_rows(
        catalog: &Catalog,
        project: &Project,
        mut rows: Vec<Workspace>,
    ) -> (Vec<Workspace>, Vec<Workspace>) {
        let hidden = catalog.archived.get(&project.path);
        if !catalog.checkout_archives.is_empty() {
            lineage::archive::Record::adjust_rows(&catalog.checkout_archives, project, &mut rows);
        }
        if let Some(entries) = catalog.metadata.get(&project.path) {
            rows.sort_by_key(|w| {
                entries
                    .get(&w.path)
                    .and_then(|m| {
                        m.runtime_sort_order
                            .map(|rank| -i128::from(rank))
                            .or_else(|| m.order.map(i128::from))
                    })
                    .unwrap_or(i128::MAX)
            });
        }
        rows.into_iter()
            .partition(|w| !hidden.is_some_and(|paths| paths.contains(&w.path)))
    }

    fn catalog_lock(&self) -> io::Result<File> {
        fs::create_dir_all(&self.directory)?;
        // Lock a stable inode, since each commit replaces the catalog file.
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.directory.join("projects.lock"))
    }

    fn change_catalog<T>(
        &self,
        change: impl FnOnce(&mut Catalog) -> io::Result<T>,
    ) -> io::Result<T> {
        self.change_catalog_if(|catalog| Ok((change(catalog)?, true)))
    }

    fn change_catalog_if<T>(
        &self,
        change: impl FnOnce(&mut Catalog) -> io::Result<(T, bool)>,
    ) -> io::Result<T> {
        let lock = self.catalog_lock()?;
        reach::lock_catalog(&lock, false)?;
        let (previous, mut catalog) = self.read_catalog()?;
        let (result, changed) = change(&mut catalog)?;
        if !changed {
            return Ok(result);
        }
        // Catalog writes can replace an account or repository registration, including away and back.
        if let Some(policy) = &mut catalog.github_check_policy {
            policy.generation = policy
                .generation
                .checked_add(1)
                .ok_or_else(|| invalid("GitHub check policy generation exhausted"))?;
        }
        self.persist_catalog(&catalog, previous.as_deref())?;
        Ok(result)
    }

    /// `previous` is what the catalog was read from under the same lock.
    fn persist_catalog(&self, catalog: &Catalog, previous: Option<&[u8]>) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(catalog)?;
        if let Some(previous) = previous {
            self.keep_backup(previous);
        }
        self.replace_catalog(&bytes)
    }

    fn replace_catalog(&self, bytes: &[u8]) -> io::Result<()> {
        let mut temp = NamedTempFile::new_in(&self.directory)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let path = self.directory.join(catalog_recovery::FILE);
        // Windows refuses to replace a file while someone reads it, which takes a moment.
        let mut tries = if cfg!(windows) { 200 } else { 0 };
        loop {
            match temp.persist(&path) {
                Ok(_) => break,
                Err(e) if tries > 0 && e.error.kind() == ErrorKind::PermissionDenied => {
                    temp = e.file;
                    tries -= 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(e.error),
            }
        }
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

impl Project {
    /// Whether it is a bare repository. It can have worktrees, but no main checkout, and nothing
    /// is to be written into its folder as if it were one.
    pub fn is_bare(&self) -> bool {
        self.kind == ProjectKind::Git && is_bare(&self.path)
    }

    /// Stable catalog identifier used by paired runtime clients.
    pub fn runtime_id(&self) -> String {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(self.path.as_os_str().as_encoded_bytes());
        URL_SAFE_NO_PAD.encode(&digest[..24])
    }

    /// What Orca gives a script that runs in this worktree of the project, also under the names
    /// an imported Conductor script reads.
    pub fn script_variables(&self, worktree: &Path) -> [(&'static str, OsString); 9] {
        let (root, here) = (&self.path, worktree);
        let name = worktree.file_name().unwrap_or_default();
        let id = format!("{}::{}", self.runtime_id(), worktree.display());
        [
            ("ORCA_ROOT_PATH", root.into()),
            ("ORCA_WORKTREE_PATH", here.into()),
            ("ORCA_WORKSPACE_NAME", name.into()),
            ("ORCA_WORKSPACE_ID", id.clone().into()),
            ("ORCA_WORKTREE_ID", id.into()),
            ("CONDUCTOR_ROOT_PATH", root.into()),
            ("CONDUCTOR_WORKSPACE_PATH", here.into()),
            ("CONDUCTOR_WORKSPACE_NAME", name.into()),
            ("GHOSTX_ROOT_PATH", root.into()),
        ]
    }

    fn from_path(path: &Path, kind: ProjectKind) -> io::Result<Self> {
        let path = directory(path)?;
        let path = match kind {
            ProjectKind::Git => git::project_root(&path)?
                .ok_or_else(|| invalid(format!("Not a Git checkout: {}", path.display())))?,
            ProjectKind::Folder => path,
        };
        Self::local(path, kind)
    }

    fn local(path: PathBuf, kind: ProjectKind) -> io::Result<Self> {
        let full_path = path
            .to_str()
            .ok_or_else(|| invalid("Project paths must be valid UTF-8"))?;
        let name = git::folder_name(&path).and_then(|s| s.to_str());
        let name = name.unwrap_or(full_path);
        let name = if kind == ProjectKind::Git && is_bare(&path) {
            let short = name.strip_suffix(".git");
            short.filter(|name| !name.is_empty()).unwrap_or(name)
        } else {
            name
        };
        let name = name.to_owned();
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

impl Catalog {
    fn register(&mut self, project: Project) -> io::Result<Project> {
        if let Some(old) = self.projects.iter().find(|p| p.path == project.path) {
            if old.kind != project.kind {
                return Err(invalid("Path already registered with another project kind"));
            }
            return Ok(old.clone());
        }
        // A moved record may still own the ID originally derived from this path.
        if project.kind == ProjectKind::Folder && !self.folder_ids.is_empty() {
            let id = folders::Folder::default_id(&project);
            if self.folder_ids.values().any(|owned| owned == &id) {
                self.folder_ids
                    .insert(project.path.clone(), uuid::Uuid::new_v4().to_string());
            }
        }
        if project.kind == ProjectKind::Folder {
            self.folder_removal_ids
                .insert(project.path.clone(), uuid::Uuid::new_v4().to_string());
        }
        self.projects.push(project.clone());
        Ok(project)
    }
}

#[cfg(test)]
mod try_lock_settled_tests {
    use std::{fs, io, thread, time::Duration};

    #[test]
    fn a_lock_held_only_by_a_passing_duplicate_is_taken() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("lock");
        let first = fs::File::create(&path)?;
        first.lock()?;
        // A spawning child's copy of the descriptor keeps the lock after this process drops its own.
        let child = first.try_clone()?;
        drop(first);
        let gone = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            drop(child);
        });
        super::try_lock_settled(&fs::File::open(&path)?)?;
        gone.join().unwrap();
        // A holder that stays is still refused rather than waited for.
        let held = fs::File::open(&path)?;
        held.lock()?;
        let refused = super::try_lock_settled(&fs::File::open(&path)?).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::WouldBlock);
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod test_program;
