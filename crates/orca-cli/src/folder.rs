use clap::Subcommand;
use orca_workspace::Store;
use std::io;

#[derive(Subcommand)]
pub enum Action {
    /// Read registered folder records, including archived and currently missing folders.
    List,
    /// Inspect a saved folder ID, group root, or explicitly named local path.
    PathStatus(orca_remote::FolderPathArgs),
}

pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    let folders = store.folders()?;
    match action {
        Action::List => super::print(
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
        ),
        Action::PathStatus(args) => {
            let s = folders.status(&args.selector())?;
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
