use crate::{Project, ProjectKind, Store, canonical_path, invalid, project_index, workspaces};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read},
    path::Path,
};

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
#[derive(Serialize)]
pub struct CommandText {
    pub source: &'static str,
    pub content: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hooks {
    pub setup: Option<CommandText>,
    pub archive: Option<CommandText>,
    pub issue_command: Option<CommandText>,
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
fn config(dir: &Dir) -> io::Result<Config> {
    let Some(text) = read(dir, "orca.yaml", 1024 * 1024)? else {
        return Ok(Config::default());
    };
    if text.trim().is_empty() {
        return Ok(Config::default());
    }
    serde_yaml_ng::from_str(&text).map_err(|e| invalid(format!("Invalid orca.yaml: {e}")))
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
        let dir = group_directory(&path)?;
        let cfg = config(&dir)?;
        Ok(Hooks {
            setup: command("orca.yaml", cfg.scripts.setup)?,
            archive: command("orca.yaml", cfg.scripts.archive)?,
            issue_command: command("orca.yaml", cfg.issue_command)?,
        })
    }

    pub fn repo_hooks(&self, project: &Project, target: Option<&Path>) -> io::Result<Hooks> {
        self.repo_settings(&project.path)?;
        let primary = Dir::open_ambient_dir(&project.path, cap_std::ambient_authority())?;
        let source = config(&primary)?;
        let setup = match target {
            None => source.scripts.setup,
            Some(target) => {
                let target = canonical_path(target)?;
                if !workspaces(project)?.iter().any(|w| w.path == target) {
                    return Err(invalid("Choose a worktree belonging to this project"));
                }
                config(&Dir::open_ambient_dir(
                    target,
                    cap_std::ambient_authority(),
                )?)?
                .scripts
                .setup
            }
        };
        let issue_command = self.repo_issue_command(project)?;
        Ok(Hooks {
            setup: command("orca.yaml", setup)?,
            archive: command("orca.yaml", source.scripts.archive)?,
            issue_command,
        })
    }
    pub fn repo_issue_command(&self, project: &Project) -> io::Result<Option<CommandText>> {
        let (profile, shared_only) = self.issue_override(project)?;
        if let Some(text) = command("ruca profile", profile)? {
            return Ok(Some(text));
        }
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
        command("orca.yaml", config(&primary)?.issue_command)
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
