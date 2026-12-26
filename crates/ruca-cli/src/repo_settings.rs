use clap::{Args, Subcommand};
use ruca_workspace::Store;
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
    /// Read the installed checkout's shared setup/archive preview and review hashes.
    HooksRead(ruca_remote::HookSourceArgs),
    /// Check the installed checkout's projected shared hook configuration.
    HooksCheck(ruca_remote::HookSourceArgs),
    /// Inspect setup and archive commands suggested by repository configuration files.
    SetupImports,
    /// Show the issue command or override it privately for this repository.
    IssueCommand {
        #[arg(long, conflicts_with = "clear")]
        file: Option<PathBuf>,
        #[arg(long)]
        clear: bool,
    },
    /// Inspect, clear or select the owner-approved stdin/stdout formatter for this project.
    Formatter {
        #[arg(long, conflicts_with = "clear")]
        program: Option<PathBuf>,
        /// One literal argument; file and relativeFile placeholders are expanded after parsing.
        #[arg(long = "arg", allow_hyphen_values = true, requires = "program")]
        args: Vec<String>,
        #[arg(long, requires = "program")]
        include: Vec<String>,
        #[arg(long)]
        clear: bool,
    },
    Show,
    SetBase {
        base: String,
    },
    ResetBase,
    /// Show, choose or clear the folder this project's new worktrees go in. Existing ones stay.
    WorktreeFolder {
        /// A relative one starts at the project, not at the current directory.
        #[arg(conflicts_with = "clear")]
        folder: Option<PathBuf>,
        /// Use the managed directory of the profile again.
        #[arg(long)]
        clear: bool,
    },
    /// Replace the owner-configured untracked symlinks excluded from whole-worktree staging.
    SharedLinks {
        #[arg(
            long = "path",
            required_unless_present = "clear",
            conflicts_with = "clear"
        )]
        paths: Vec<String>,
        #[arg(long)]
        clear: bool,
    },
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
        let check = matches!(&self.action, Action::HooksCheck(_));
        let settings = match self.action {
            Action::HooksRead(args) | Action::HooksCheck(args) => {
                let hooks = if let Some(blocked) = ruca_remote::wsl::distro_block(path) {
                    // Resolving an unregistered UNC path could wake the distribution.
                    let absolute = std::path::absolute(path)?;
                    if !store.list()?.iter().any(|project| project.path == absolute) {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "Choose a registered WSL project path",
                        ));
                    }
                    ruca_workspace::hook_inspection::unavailable(
                        check,
                        &blocked.name,
                        blocked.reason,
                    )
                } else if let Some(source) = args.source() {
                    store.source_hook_inspection(path, source.refs(), check)?
                } else {
                    store.checkout_hook_inspection(path, check)?
                };
                return super::print(
                    json,
                    "hooks",
                    &hooks,
                    [serde_json::to_string_pretty(&hooks)?],
                );
            }
            Action::SetupImports => {
                let candidates = store.setup_imports(path)?;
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
            Action::Formatter {
                program,
                args,
                include,
                clear,
            } => {
                if let Some(program) = program {
                    let config =
                        ruca_workspace::formatter::Formatter::selected(&program, args, include)?;
                    store.set_formatter(path, Some(config))?;
                } else if clear {
                    store.set_formatter(path, None)?;
                }
                let config = store.formatter(path)?;
                return super::print(
                    json,
                    "formatter",
                    &config,
                    [serde_json::to_string_pretty(&config)?],
                );
            }
            Action::SharedLinks { paths, .. } => store.set_shared_links(path, &paths)?,
            Action::Show => store.repo_settings(path)?,
            Action::WorktreeFolder { folder, clear } => {
                if clear || folder.is_some() {
                    store.set_worktree_folder(path, folder.as_deref())?;
                }
                let folder = store.repo_settings(path)?.worktree_folder;
                if let Some(folder) = &folder
                    && let Some(risk) = ruca_workspace::worktree_risk(
                        &ruca_workspace::worktree_place(&store.get(path)?.path, folder)?,
                    )
                {
                    eprintln!("ruca: {risk}");
                }
                let rows = folder.iter().map(|f| f.display());
                return super::print(json, "worktreeFolder", &folder, rows);
            }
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
                .worktree_folder
                .iter()
                .map(|f| format!("Worktree folder: {}", f.display())),
        );
        rows.extend(
            settings
                .symlink_paths
                .iter()
                .map(|p| format!("Shared link: {p}")),
        );
        rows.extend(
            settings
                .sparse_presets
                .iter()
                .map(|(name, dirs)| format!("{name}: {}", dirs.join(", "))),
        );
        super::print(json, "settings", &settings, rows)
    }
}
