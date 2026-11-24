use super::{print, resolve_workspace};
use clap::Subcommand;
use orca_workspace::Store;
use std::{io, path::PathBuf};
#[derive(Subcommand)]
pub enum Action {
    Add {
        url: String,
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
    },
    Remove {
        url: String,
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
    },
    List {
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
    },
    Find {
        query: String,
        #[arg(long, conflicts_with = "worktree")]
        repo: Option<PathBuf>,
        #[arg(long)]
        worktree: Option<PathBuf>,
        #[arg(long)]
        include_archived: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
}
pub fn run(store: &Store, action: Action, json: bool) -> io::Result<()> {
    let rows = match action {
        Action::Find {
            query,
            repo,
            worktree,
            include_archived,
            limit,
        } => {
            let repo = repo.map(|p| store.get(&p).map(|r| r.path)).transpose()?;
            let ws = worktree
                .map(|p| resolve_workspace(store, &p).map(|(_, w)| w.path))
                .transpose()?;
            let (rows, truncated) = store.find_references(
                &query,
                repo.as_deref(),
                ws.as_deref(),
                include_archived,
                limit,
            )?;
            return print(
                json,
                "references",
                &serde_json::json!({"matches":rows,"truncated":truncated}),
                rows.iter()
                    .map(|r| format!("{}\t{}", r.workspace.path.display(), r.reference.url)),
            );
        }
        Action::List { worktree } => {
            let (p, w) = resolve_workspace(store, &worktree)?;
            store.references(&p.path, &w.path)?
        }
        Action::Add {
            ref worktree,
            ref url,
        }
        | Action::Remove {
            ref worktree,
            ref url,
        } => {
            let (p, w) = resolve_workspace(store, worktree)?;
            store.edit_reference(&p, &w, url, matches!(action, Action::Add { .. }))?
        }
    };
    print(json, "references", &rows, rows.iter().map(|r| &r.url))
}
