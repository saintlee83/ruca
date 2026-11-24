use clap::{Args, Subcommand};
use orca_workspace::Store;
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Options {
    #[arg(long)]
    repo: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Inspect setup/archive scripts and the effective issue command without executing them.
    Hooks {
        #[arg(long)]
        worktree: Option<PathBuf>,
    },
    /// Inspect setup commands suggested by the project package manager.
    SetupImports,
    /// Show the issue command or override it privately for this repository.
    IssueCommand {
        #[arg(long, conflicts_with = "clear")]
        file: Option<PathBuf>,
        #[arg(long)]
        clear: bool,
    },
    Show,
    SetBase {
        base: String,
    },
    ResetBase,
    SavePreset {
        name: String,
        #[arg(required = true)]
        directories: Vec<String>,
    },
    RemovePreset {
        name: String,
    },
    Refs {
        #[arg(default_value = "")]
        query: String,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long)]
        remote: bool,
    },
}
impl Options {
    pub fn run(self, store: &Store, json: bool) -> io::Result<()> {
        let path = &self.repo;
        let settings = match self.action {
            Action::SetupImports => {
                let project = store.get(path)?;
                let mut candidates = Vec::new();
                if project.kind == orca_workspace::ProjectKind::Git {
                    let dir = cap_std::fs::Dir::open_ambient_dir(
                        project.path,
                        cap_std::ambient_authority(),
                    )?;
                    if let Some(manager) = orca_workspace::manifest_tools::package_manager(&dir)? {
                        candidates.push(manager.setup_candidate());
                    }
                }
                return super::print(
                    json,
                    "candidates",
                    &candidates,
                    [serde_json::to_string_pretty(&candidates)?],
                );
            }
            Action::Hooks { worktree } => {
                let hooks = store.repo_hooks(&store.get(path)?, worktree.as_deref())?;
                return super::print(
                    json,
                    "hooks",
                    &hooks,
                    [serde_json::to_string_pretty(&hooks)?],
                );
            }
            Action::IssueCommand { file, clear } => {
                if clear || file.is_some() {
                    let text = if clear {
                        None
                    } else {
                        Some(super::body::read_text(None, file)?)
                    };
                    store.set_issue_command(path, text)?;
                }
                let cmd = store.repo_issue_command(&store.get(path)?)?;
                return super::print(
                    json,
                    "issueCommand",
                    &cmd,
                    cmd.as_ref().map(|c| c.content.as_str()),
                );
            }
            Action::Show => store.repo_settings(path)?,
            Action::SetBase { base } => store.set_base(path, Some(&base))?,
            Action::ResetBase => store.set_base(path, None)?,
            Action::SavePreset { name, directories } => {
                store.sparse_preset(path, &name, Some(&directories))?
            }
            Action::RemovePreset { name } => store.sparse_preset(path, &name, None)?,
            Action::Refs {
                query,
                limit,
                remote,
            } => {
                let refs = store.search_repo_refs(path, &query, limit, remote)?;
                return super::print(json, "refs", &refs, &refs);
            }
        };
        let mut rows = vec![format!(
            "Base: {}",
            settings.base_ref.as_deref().unwrap_or("HEAD")
        )];
        rows.extend(
            settings
                .sparse_presets
                .iter()
                .map(|(name, dirs)| format!("{name}: {}", dirs.join(", "))),
        );
        super::print(json, "settings", &settings, rows)
    }
}
