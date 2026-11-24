use clap::Subcommand;
use orca_workspace::{
    Store,
    groups::{Update, scan_nested},
};
use std::{io, path::PathBuf};

#[derive(Subcommand)]
pub enum Action {
    List,
    /// Read the setup and archive hooks configured at the registered group root.
    CheckHooks {
        id: String,
    },
    Create {
        name: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    Update {
        id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        collapsed: Option<bool>,
        #[arg(long)]
        color: Option<String>,
        #[arg(long)]
        order: Option<i64>,
    },
    /// Apply a JSON array of groupId/name/isCollapsed/color/tabOrder patches atomically.
    UpdateMany {
        file: PathBuf,
    },
    Move {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long, conflicts_with = "ungroup", required_unless_present = "ungroup")]
        group: Option<String>,
        #[arg(long)]
        ungroup: bool,
        #[arg(long, requires = "group")]
        position: Option<usize>,
    },
    /// Remove the group hierarchy, keeping all repositories and their files.
    Delete {
        id: String,
    },
    Scan {
        path: PathBuf,
    },
    /// Register the selected paths returned by scan. An optional group collects ungrouped projects.
    Import {
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        group: Option<String>,
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}
pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    match action {
        Action::List => {
            let g = store.groups()?;
            super::print(
                json,
                "groups",
                &g,
                g.iter().map(|g| format!("{}\t{}", g.id, g.name)),
            )
        }
        Action::Create { name, parent, path } => {
            let g = store.create_group(&name, parent, path.as_deref())?;
            super::print(json, "group", &g, [&g.id])
        }
        Action::Update {
            id,
            name,
            collapsed,
            color,
            order,
        } => {
            let g = store.update_groups(vec![Update {
                group_id: id,
                name,
                is_collapsed: collapsed,
                tab_order: order,
                color,
            }])?;
            super::print(json, "group", &g[0], [&g[0].id])
        }
        Action::UpdateMany { file } => {
            let body = super::body::read_text(None, Some(file))?;
            let g = store.update_groups(serde_json::from_str(&body)?)?;
            super::print(json, "groups", &g, g.iter().map(|g| &g.id))
        }
        Action::Move {
            repo,
            group,
            position,
            ..
        } => {
            let p = store.move_group_project(&repo, group.as_deref(), position)?;
            super::print(json, "project", &p, [p.path.display()])
        }
        Action::Delete { id } => {
            store.delete_group(&id)?;
            super::print(json, "deleted", &id, [&id])
        }
        Action::CheckHooks { id } => {
            let hooks = store.group_hooks(&id)?;
            super::print(
                json,
                "hooks",
                &hooks,
                [serde_json::to_string_pretty(&hooks)?],
            )
        }
        Action::Scan { path } => {
            let result = scan_nested(&path)?;
            if result.truncated && !json {
                eprintln!("ruca: nested repository scan truncated");
            }
            super::print(
                json,
                "scan",
                &result,
                result.repositories.iter().map(|p| p.display()),
            )
        }
        Action::Import { root, group, paths } => {
            let rows = store.import_nested(&root, &paths, group.as_deref())?;
            super::print(
                json,
                "projects",
                &rows,
                rows.iter().map(|p| p.path.display()),
            )
        }
    }
}
