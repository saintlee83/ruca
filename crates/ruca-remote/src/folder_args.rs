use ruca_workspace::folders::Selector;
use std::path::PathBuf;

#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("folder_lookup").required(true).args(["id", "group", "path"])))]
pub struct FolderPathArgs {
    /// Saved folder workspace ID from the folder listing.
    #[arg(long, allow_hyphen_values = true)]
    id: Option<String>,
    /// Registered project group whose base directory should be checked.
    #[arg(long, allow_hyphen_values = true)]
    group: Option<String>,
    /// Absolute folder path on the selected host.
    #[arg(long)]
    path: Option<PathBuf>,
    /// The connection owning this path, where supplied by a client.
    #[arg(long, requires = "path")]
    connection_id: Option<String>,
}

impl FolderPathArgs {
    pub fn selector(self) -> Selector {
        match (self.id, self.group, self.path) {
            (Some(folder_workspace_id), None, None) => Selector::FolderWorkspace {
                folder_workspace_id,
            },
            (None, Some(project_group_id), None) => Selector::ProjectGroup { project_group_id },
            (None, None, Some(path)) => Selector::Path {
                path,
                connection_id: self.connection_id,
            },
            _ => unreachable!("clap requires one folder selector"),
        }
    }
}

#[derive(clap::Args)]
pub struct FolderUpdateArgs {
    /// Exact folder workspace ID from the folder listing.
    #[arg(long, allow_hyphen_values = true)]
    id: String,
    /// Object containing the folder metadata fields to change.
    #[arg(long,value_parser=parse_changes, required_unless_present="folder_path", conflicts_with="folder_path")]
    updates: Option<ruca_workspace::folders::Changes>,
    /// Reconnect a missing folder to this existing canonical host directory.
    #[arg(long, required_unless_present = "updates")]
    folder_path: Option<PathBuf>,
}
fn parse_changes(s: &str) -> Result<ruca_workspace::folders::Changes, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}
impl FolderUpdateArgs {
    pub fn request(self) -> ruca_workspace::folders::Update {
        ruca_workspace::folders::Update {
            folder_workspace_id: self.id,
            require_unique_id: Some(true),
            updates: self.updates.unwrap_or_else(|| {
                ruca_workspace::folders::Changes::relink(
                    self.folder_path
                        .expect("clap requires updates or folder-path"),
                )
            }),
        }
    }
}

#[derive(clap::Args)]
pub struct FolderDeleteArgs {
    /// Exact saved folder workspace ID.
    #[arg(long, allow_hyphen_values = true)]
    id: String,
    /// Request an archive hook. This host rejects hook-enabled folder removal.
    #[arg(long)]
    run_hooks: bool,
    /// Request an archive hook override.
    #[arg(long, requires = "run_hooks")]
    allow_failed_archive_hook: bool,
}
impl FolderDeleteArgs {
    pub fn request(self) -> ruca_workspace::folders::Delete {
        ruca_workspace::folders::Delete {
            folder_workspace_id: self.id,
            require_unique_id: true,
            run_hooks: self.run_hooks,
            allow_failed_archive_hook: self.allow_failed_archive_hook,
        }
    }
}

#[derive(clap::Args)]
pub struct FolderCreateArgs {
    /// Saved project group ID.
    #[arg(long, allow_hyphen_values = true)]
    group: String,
    /// Existing local folder. Defaults to the group's saved parent directory.
    #[arg(long)]
    path: Option<PathBuf>,
    /// Display name for the new registration.
    #[arg(long)]
    name: Option<String>,
    /// Primary issue or review as a JSON object.
    #[arg(long, value_parser = parse_json)]
    linked_task: Option<serde_json::Value>,
    /// Ordered JSON array of issues and reviews to attach.
    #[arg(long, value_parser = parse_json)]
    linked_items: Option<serde_json::Value>,
}
fn parse_json(text: &str) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::from_str(text)
}
impl FolderCreateArgs {
    pub fn request(self) -> std::io::Result<ruca_workspace::folders::Create> {
        let mut request = serde_json::json!({"projectGroupId":self.group,"folderPath":self.path,"name":self.name,"linkedTask":self.linked_task});
        if let Some(items) = self.linked_items {
            request["linkedItems"] = items;
        }
        Ok(serde_json::from_value(request)?)
    }
}
