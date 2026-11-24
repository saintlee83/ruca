use clap::Subcommand;
use orca_workspace::Store;
use std::io;

#[derive(Subcommand)]
pub enum Action {
    /// Read registered folder records, including archived and currently missing folders.
    List,
    /// Update saved metadata of one registered plain folder.
    Update(orca_remote::FolderUpdateArgs),
    /// Forget one folder registration and preserve its files and sessions.
    Delete(orca_remote::FolderDeleteArgs),
    /// Register an existing plain folder in a project group.
    Create(orca_remote::FolderCreateArgs),
    /// Inspect a saved folder ID, group root, or explicitly named local path.
    PathStatus(orca_remote::FolderPathArgs),
}

pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    match action {
        Action::Update(args) => {
            let folder = store.update_folder(args.request(), |_| true)?;
            super::print(json, "folderWorkspace", &folder, [&folder.id])
        }
        Action::Create(args) => {
            let folder = store.create_folder(args.request()?)?;
            super::print(json, "folderWorkspace", &folder, [&folder.id])
        }
        Action::Delete(args) => {
            let deleted = store.delete_folder(&args.request())?;
            super::print(json, "deleted", &deleted, [deleted])
        }
        Action::List => {
            let folders = store.folders()?;
            super::print(
                json,
                "folderWorkspaces",
                &folders.rows,
                folders.rows.iter().map(|f| {
                    format!(
                        "{}\t{}\t{}\t{}",
                        f.id,
                        f.name,
                        if f.is_archived { "archived" } else { "active" },
                        f.folder_path.display()
                    )
                }),
            )
        }
        Action::PathStatus(args) => {
            let s = store.folders()?.status(&args.selector())?;
            super::print(
                json,
                "status",
                &s,
                [format!(
                    "{}\t{}",
                    s.path.display(),
                    s.reason.unwrap_or("directory")
                )],
            )
        }
    }
}
