use super::{print, resolve_workspace};
use clap::Subcommand;
use ruca_workspace::{Store, references::Edit};
use std::{io, path::PathBuf};
#[derive(clap::Args)]
pub struct Target {
    url: String,
    #[arg(long, default_value = "active")]
    worktree: PathBuf,
}

#[derive(Subcommand)]
pub enum Action {
    Add(Target),
    Remove(Target),
    /// Attach and mark a reference as selected in this Git worktree.
    Select(Target),
    /// Keep the attachment and clear its selection in this Git worktree.
    Deselect(Target),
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
            let mut repo = repo.map(|p| store.get(&p).map(|r| r.path)).transpose()?;
            let ws = if let Some(path) = worktree {
                let (project, workspace) = resolve_workspace(store, &path)?;
                repo = Some(project.path);
                Some(workspace.path)
            } else {
                None
            };
            let (rows, truncated) = store.find_references(
                &query,
                repo.as_deref(),
                ws.as_deref(),
                include_archived,
                limit,
                |project, error| {
                    let error = error.unwrap_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "Its folder is missing")
                    });
                    let message = format!("{}: {error}", project.path.display());
                    if repo.is_some() {
                        return Err(io::Error::new(error.kind(), message));
                    }
                    eprintln!("ruca: left out {message}");
                    Ok(())
                },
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
        Action::Add(ref target)
        | Action::Remove(ref target)
        | Action::Select(ref target)
        | Action::Deselect(ref target) => {
            let (p, w) = resolve_workspace(store, &target.worktree)?;
            let edit = match action {
                Action::Add(_) => Edit::Attach,
                Action::Remove(_) => Edit::Remove,
                Action::Select(_) => Edit::Select,
                Action::Deselect(_) => Edit::Deselect,
                _ => unreachable!(),
            };
            store.update_reference(&p, &w, &target.url, edit)?
        }
    };
    print(json, "references", &rows, rows.iter().map(|r| &r.url))
}
