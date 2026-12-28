use crate::{
    Project, ProjectKind, Store, canonical_path, changes::bounded_bytes, git, invalid,
    project_index, repo_settings::resolve_base, workspaces,
};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

const CONFIG: &str = "orca.yaml";
const CONFIG_BYTES: usize = 1024 * 1024;
const FIELD_BYTES: usize = 64 * 1024;
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    scripts: Scripts,
    issue_command: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Scripts {
    setup: Option<String>,
    archive: Option<String>,
}
#[derive(Clone, Serialize)]
pub struct CommandText {
    pub source: &'static str,
    pub content: String,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hooks {
    pub setup: Option<CommandText>,
    pub archive: Option<CommandText>,
    pub issue_command: Option<CommandText>,
    /// The issue command of the repository, also where this profile has its own in its place.
    #[serde(skip)]
    pub shared_issue_command: Option<CommandText>,
}

pub(crate) fn read(dir: &Dir, name: &str, limit: usize) -> io::Result<Option<String>> {
    read_config(dir, name, limit, false)
}

/// Bounded, no-follow text from a single-link regular file beneath an already opened directory.
pub fn read_single_config(dir: &Dir, name: &str, limit: usize) -> io::Result<Option<String>> {
    read_config(dir, name, limit, true)
}

pub(crate) fn read_config(
    dir: &Dir,
    name: &str,
    limit: usize,
    single_link: bool,
) -> io::Result<Option<String>> {
    let metadata = match dir.symlink_metadata(name) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    if single_link && cap_std::fs::MetadataExt::file_attributes(&metadata) & 0x400 != 0 {
        return Ok(None);
    }
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(invalid(format!("Expected a bounded regular file: {name}")));
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let mut text = String::new();
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(name, &options)?;
    let metadata = file.metadata()?;
    if single_link && cap_fs_ext::MetadataExt::nlink(&metadata) != 1 {
        return Ok(None);
    }
    #[cfg(windows)]
    if single_link && cap_std::fs::MetadataExt::file_attributes(&metadata) & 0x400 != 0 {
        return Ok(None);
    }
    if !metadata.is_file() {
        return Err(invalid("Configuration must be a regular file"));
    }
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(invalid("Configuration exceeds its size limit"));
    }
    Ok(Some(text))
}
fn parsed(text: &str) -> io::Result<Config> {
    if text.trim().is_empty() {
        return Ok(Config::default());
    }
    serde_yaml_ng::from_str(text).map_err(|e| invalid(format!("Invalid orca.yaml: {e}")))
}
fn config(dir: &Dir) -> io::Result<Config> {
    read(dir, CONFIG, CONFIG_BYTES)?.map_or_else(|| Ok(Config::default()), |text| parsed(&text))
}
/// As `config` finds it in a checkout of this commit, where a link is no configuration either.
/// Only with `fetch` a partial clone gets what it lacks for that from its remote.
fn config_at(project: &Project, commit: &str, fetch: bool) -> io::Result<Config> {
    let git = || {
        let mut git = git::git(&project.path);
        if !fetch {
            git.env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_ALLOW_PROTOCOL", "");
        }
        git
    };
    let mut list = git();
    list.args(["ls-tree", "-z", "--full-tree", commit, "--", CONFIG]);
    let (entry, _) = bounded_bytes(&mut list, 4096)?;
    if entry.is_empty() {
        return Ok(Config::default());
    }
    let entry = String::from_utf8_lossy(&entry);
    let mut fields = entry.split_whitespace();
    let blob = match (fields.next(), fields.next(), fields.next()) {
        (Some("100644" | "100755"), Some("blob"), Some(id)) => id,
        _ => return Err(invalid("Expected a bounded regular file: orca.yaml")),
    };
    let mut show = git();
    let (bytes, cut) = bounded_bytes(show.args(["cat-file", "blob", blob]), CONFIG_BYTES)?;
    if cut {
        return Err(invalid("Configuration exceeds its size limit"));
    }
    parsed(std::str::from_utf8(&bytes).map_err(|_| invalid("orca.yaml is not UTF-8 text"))?)
}
fn worktree_of(project: &Project, target: &Path) -> io::Result<PathBuf> {
    let target = canonical_path(target)?;
    if !workspaces(project)?.iter().any(|w| w.path == target) {
        return Err(invalid("Choose a worktree belonging to this project"));
    }
    Ok(target)
}

/// The part of the desktop's own settings that decides which scripts run for a project.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Desktop {
    settings: DesktopScripts,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct DesktopScripts {
    local_setup: BTreeMap<String, String>,
    skip_setup: BTreeSet<String>,
    local_archive: BTreeMap<String, String>,
}
fn command(source: &'static str, value: Option<String>) -> io::Result<Option<CommandText>> {
    let Some(text) = value else { return Ok(None) };
    if text.len() > FIELD_BYTES || text.contains('\0') {
        return Err(invalid("A command must be text of at most 64 KiB"));
    }
    Ok((!text.trim().is_empty()).then(|| CommandText {
        source,
        content: text.trim().to_owned(),
    }))
}
pub fn group_directory(path: &Path) -> io::Result<Dir> {
    if !path.is_absolute() {
        return Err(invalid("Expected an absolute group path"));
    }
    let root = path
        .ancestors()
        .last()
        .ok_or_else(|| invalid("Invalid group root"))?;
    let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
    for component in path.strip_prefix(root).map_err(io::Error::other)?.iter() {
        dir = dir.open_dir_nofollow(component)?;
    }
    Ok(dir)
}
impl Store {
    pub fn group_hooks(&self, id: &str) -> io::Result<Hooks> {
        let path = self
            .groups()?
            .into_iter()
            .find(|g| g.id == id)
            .and_then(|g| g.parent_path)
            .ok_or_else(|| invalid("Choose a registered project group with a local parent path"))?;
        crate::reach::answers(&path)?;
        let dir = group_directory(&path)?;
        let cfg = config(&dir)?;
        Ok(Hooks {
            setup: command("orca.yaml", cfg.scripts.setup)?,
            archive: command("orca.yaml", cfg.scripts.archive)?,
            issue_command: command("orca.yaml", cfg.issue_command)?,
            shared_issue_command: None,
        })
    }

    pub fn repo_hooks(&self, project: &Project, target: Option<&Path>) -> io::Result<Hooks> {
        self.repo_settings(&project.path)?;
        let source = self.project_config(project)?;
        let setup = match target {
            None => source.scripts.setup,
            Some(target) => {
                let target = worktree_of(project, target)?;
                config(&Dir::open_ambient_dir(
                    target,
                    cap_std::ambient_authority(),
                )?)?
                .scripts
                .setup
            }
        };
        let (own, shared_only) = self.issue_override(project)?;
        let own = command("ruca profile", own)?;
        let shared =
            self.repository_issue_command(project, shared_only, || Ok(source.issue_command));
        let shared = match own {
            // Its own command stands whatever the repository's files hold.
            Some(_) => shared.unwrap_or_default(),
            None => shared?,
        };
        Ok(Hooks {
            setup: command("orca.yaml", setup)?,
            archive: command("orca.yaml", source.scripts.archive)?,
            issue_command: own.or_else(|| shared.clone()),
            shared_issue_command: shared,
        })
    }
    /// The project's own `orca.yaml`: as it is in the main checkout, or without one, as in a bare
    /// repository, in the commit that new worktrees start from.
    fn project_config(&self, project: &Project) -> io::Result<Config> {
        if !project.is_bare() {
            let primary = Dir::open_ambient_dir(&project.path, cap_std::ambient_authority())?;
            return config(&primary);
        }
        let settings = self.repo_settings(&project.path)?;
        match resolve_base(project, settings.start(None)) {
            Ok(commit) => config_at(project, &commit, false),
            // HEAD can name a branch that is still to come.
            Err(_) if settings.base_ref.is_none() => Ok(Config::default()),
            Err(e) => Err(e),
        }
    }
    fn desktop_scripts(&self) -> io::Result<DesktopScripts> {
        match fs::read(self.profile_dir().join("desktop.json")) {
            Ok(saved) => Ok(serde_json::from_slice::<Desktop>(&saved)?.settings),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(DesktopScripts::default()),
            Err(e) => Err(e),
        }
    }
    /// The script to run before a worktree of the project is deleted: the desktop's local one, or
    /// else the one in the project's own `orca.yaml`.
    pub fn archive_script(&self, project: &Project) -> io::Result<Option<CommandText>> {
        let key = project.path.to_string_lossy();
        match self.desktop_scripts()?.local_archive.remove(key.as_ref()) {
            Some(local) => command("local settings", Some(local)),
            None => command(CONFIG, self.project_config(project)?.scripts.archive),
        }
    }
    /// What sets up a new worktree of the project: the desktop's local script or the one in the
    /// worktree's `orca.yaml`, and nothing for a project whose setup is Never.
    fn setup_script(
        &self,
        project: &Project,
        shared: impl FnOnce() -> io::Result<Config>,
    ) -> io::Result<Option<CommandText>> {
        let mut desktop = self.desktop_scripts()?;
        let key = project.path.to_string_lossy();
        if desktop.skip_setup.contains(key.as_ref()) {
            return Ok(None);
        }
        match desktop.local_setup.remove(key.as_ref()) {
            Some(local) => command("local settings", Some(local)),
            None => command(CONFIG, shared()?.scripts.setup),
        }
    }
    /// The setup script of a worktree of this project.
    pub fn worktree_setup(
        &self,
        project: &Project,
        worktree: &Path,
    ) -> io::Result<Option<CommandText>> {
        let worktree = worktree_of(project, worktree)?;
        self.setup_script(project, || {
            config(&Dir::open_ambient_dir(
                worktree,
                cap_std::ambient_authority(),
            )?)
        })
    }
    /// The setup script of a worktree that would be made from `base` now, or from the project's
    /// own base without one.
    pub fn new_worktree_setup(
        &self,
        project: &Project,
        base: Option<&str>,
    ) -> io::Result<Option<CommandText>> {
        let settings = self.repo_settings(&project.path)?;
        self.setup_script(project, || {
            config_at(project, &resolve_base(project, settings.start(base))?, true)
        })
    }
    pub fn repo_issue_command(&self, project: &Project) -> io::Result<Option<CommandText>> {
        self.issue_command_or(project, || Ok(self.project_config(project)?.issue_command))
    }
    /// The project's issue command, or the `shared` one of its `orca.yaml`.
    fn issue_command_or(
        &self,
        project: &Project,
        shared: impl FnOnce() -> io::Result<Option<String>>,
    ) -> io::Result<Option<CommandText>> {
        let (profile, shared_only) = self.issue_override(project)?;
        if let Some(text) = command("ruca profile", profile)? {
            return Ok(Some(text));
        }
        self.repository_issue_command(project, shared_only, shared)
    }
    fn repository_issue_command(
        &self,
        project: &Project,
        shared_only: bool,
        shared: impl FnOnce() -> io::Result<Option<String>>,
    ) -> io::Result<Option<CommandText>> {
        let primary = Dir::open_ambient_dir(&project.path, cap_std::ambient_authority())?;
        let local = if shared_only {
            None
        } else {
            match primary.open_dir_nofollow(".orca") {
                Ok(dir) => read(&dir, "issue-command", FIELD_BYTES)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            }
        };
        if let Some(text) = command(".orca/issue-command", local)? {
            return Ok(Some(text));
        }
        command("orca.yaml", shared()?)
    }
    /// Return only issue-command text from the granted checkout and the local profile.
    pub fn shared_issue_command(
        &self,
        project: &Project,
        root: Dir,
    ) -> io::Result<serde_json::Value> {
        let source = crate::setup_imports::Source::open(self, root, &project.path)?;
        let (profile, shared_only) = self.issue_override(project)?;
        let use_profile = profile.as_deref().is_some_and(|s| !s.trim().is_empty());
        let local = command(
            "local",
            if use_profile {
                profile
            } else if shared_only {
                None
            } else {
                source.text(".orca/issue-command")
            },
        )?
        .map(|s| s.content.trim().to_owned());
        let shared = source
            .text("orca.yaml")
            .and_then(|text| serde_yaml_ng::from_str::<Config>(&text).ok())
            .and_then(|cfg| cfg.issue_command);
        let shared = command("shared", shared)?.map(|s| s.content.trim().to_owned());
        let mut result = serde_json::json!({
            "localContent":local, "sharedContent":shared, "effectiveContent":local.as_ref().or(shared.as_ref()),
            "localFilePath":project.path.join(".orca").join("issue-command"),
            "source": if local.is_some() { "local" } else if shared.is_some() { "shared" } else { "none" }
        });
        if use_profile {
            result["localStorage"] = "profile".into();
        }
        Ok(result)
    }
    /// A blank paired edit selects the shared command while preserving any legacy checkout file.
    pub fn write_shared_issue_command(
        &self,
        project: &Project,
        registration: &str,
        content: String,
    ) -> io::Result<()> {
        let value = command("ruca profile", Some(content))?.map(|cmd| cmd.content);
        self.edit_shared_settings(project, registration, |row| {
            row.shared_issue_only = value.is_none();
            row.settings.issue_command = value;
            Ok(())
        })
    }
    pub fn set_issue_command(&self, path: &Path, content: Option<String>) -> io::Result<()> {
        let value = command("ruca profile", content)?.map(|c| c.content);
        self.change_catalog(|c| {
            let p = &c.projects[project_index(&c.projects, path)?];
            if p.kind != ProjectKind::Git {
                return Err(invalid("Choose a Git project"));
            }
            let row = c.repo_settings.entry(p.path.clone()).or_default();
            row.settings.issue_command = value;
            row.shared_issue_only = false;
            Ok(())
        })
    }
}
