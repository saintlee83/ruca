use orca_workspace::folders::Selector;
use std::path::PathBuf;

#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("folder_lookup").required(true).args(["id", "group", "path"])))]
pub struct FolderPathArgs {
    /// Saved folder workspace ID from the folder listing.
    #[arg(long, allow_hyphen_values = true)]
    id: Option<String>,
    /// Registered project group whose base directory should be checked.
    #[arg(long)]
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
    #[arg(long,value_parser=parse_changes)]
    updates: orca_workspace::folders::Changes,
}
fn parse_changes(s: &str) -> Result<orca_workspace::folders::Changes, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}
impl FolderUpdateArgs {
    pub fn request(self) -> orca_workspace::folders::Update {
        orca_workspace::folders::Update {
            folder_workspace_id: self.id,
            require_unique_id: Some(true),
            updates: self.updates,
        }
    }
}
