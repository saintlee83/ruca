use clap::Subcommand;
use orca_workspace::{
    Store,
    groups::{ImportMode, ImportRequest, MAX_IMPORT_REQUEST, Update, scan_nested},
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
        #[arg(required_unless_present = "path_stdin", conflicts_with = "path_stdin")]
        path: Option<PathBuf>,
        /// Scan on the registered SSH login using ruca installed on that host.
        #[arg(long, conflicts_with = "path_stdin")]
        environment: Option<String>,
        /// Read one UTF-8 JSON path from stdin (used by remote callers).
        #[arg(long)]
        path_stdin: bool,
    },
    /// Register the selected paths returned by scan. An optional group collects ungrouped projects.
    Import {
        #[arg(
            long,
            required_unless_present = "request_stdin",
            conflicts_with = "request_stdin"
        )]
        root: Option<PathBuf>,
        #[arg(long, conflicts_with = "request_stdin")]
        group: Option<String>,
        /// Register in the saved SSH login's Ruca catalog and group.
        #[arg(long, conflicts_with = "request_stdin")]
        environment: Option<String>,
        /// Read a bounded JSON import selection from stdin on the target host.
        #[arg(long, conflicts_with = "paths")]
        request_stdin: bool,
        #[arg(required_unless_present = "request_stdin")]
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
        Action::Scan {
            path, environment, ..
        } => {
            let path = match path {
                Some(path) => path,
                None => {
                    use std::io::Read;
                    let mut data = Vec::new();
                    io::stdin()
                        .lock()
                        .take(64 * 1024 + 1)
                        .read_to_end(&mut data)?;
                    if data.len() > 64 * 1024 {
                        return Err(io::Error::other("Scan path exceeds the input limit"));
                    }
                    let text: String = serde_json::from_slice(&data)?;
                    if text.is_empty() || text.len() > 8192 || text.contains('\0') {
                        return Err(io::Error::other("Invalid scan path"));
                    }
                    PathBuf::from(text)
                }
            };
            let result = if let Some(name) = &environment {
                let ssh = super::ssh_target(store, name)?;
                let path = path
                    .to_str()
                    .ok_or_else(|| io::Error::other("Remote scan paths must be UTF-8"))?;
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                rt.block_on(orca_remote::ssh::scan_group(&ssh, path))
                    .map_err(io::Error::other)?
            } else {
                scan_nested(&path)?
            };
            if result.truncated && !json {
                eprintln!("ruca: nested repository scan truncated");
            }
            super::print(
                json,
                "scan",
                &result,
                result.repositories.iter().map(|p| {
                    if environment.is_some() {
                        p.to_string_lossy().escape_debug().to_string()
                    } else {
                        p.display().to_string()
                    }
                }),
            )
        }
        Action::Import {
            root,
            group,
            paths,
            environment,
            request_stdin,
        } => {
            let remote = environment.is_some();
            let rows = if request_stdin {
                use std::io::Read;
                let mut data = Vec::new();
                io::stdin()
                    .lock()
                    .take(MAX_IMPORT_REQUEST as u64 + 1)
                    .read_to_end(&mut data)?;
                if data.len() > MAX_IMPORT_REQUEST {
                    return Err(io::Error::other("Remote import input exceeds 256 KiB"));
                }
                serde_json::from_slice::<ImportRequest>(&data)?.import(store)?
            } else {
                let root = root.ok_or_else(|| io::Error::other("Select a repository scan root"))?;
                if let Some(name) = environment {
                    let ssh = super::ssh_target(store, &name)?;
                    let mode = if group.is_some() {
                        ImportMode::Group
                    } else {
                        ImportMode::Separate
                    };
                    let request = ImportRequest {
                        parent_path: root,
                        project_paths: paths,
                        group_name: group.unwrap_or_default(),
                        mode,
                    };
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(orca_remote::ssh::import_group(&ssh, &request))
                        .map_err(io::Error::other)?
                } else {
                    store.import_nested(&root, &paths, group.as_deref())?
                }
            };
            super::print(
                json,
                "projects",
                &rows,
                rows.iter().map(|p| {
                    if remote {
                        p.path.to_string_lossy().escape_debug().to_string()
                    } else {
                        p.path.display().to_string()
                    }
                }),
            )
        }
    }
}
