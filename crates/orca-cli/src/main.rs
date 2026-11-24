mod account;
mod body;
mod git;
mod gitlab;
mod issue;
mod jira;
mod linear;
mod pull;
mod worker;
use clap::{Parser, Subcommand, ValueEnum};
use orca_terminal::agents;
use orca_workspace::{
    ChangeView, Project, ProjectKind, Store, Workspace, canonical_path, read_changes, workspaces,
};
use serde::Serialize;
use serde_json::json;
use std::{
    env,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    name = "orca",
    version,
    about = "Work with local Orca projects and their workspaces"
)]
struct Cli {
    /// Print structured output for catalog commands.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Select named GitHub, GitLab, Linear or Jira credential environments.
    #[command(subcommand)]
    Account(account::Action),
    /// Import existing projects, folders, and on-disk worktree archive flags.
    #[command(subcommand)]
    Profile(ProfileAction),
    /// Save named direct or SSH-backed remote runtimes.
    #[command(subcommand)]
    Environment(EnvironmentAction),
    /// Read and review GitHub pull requests for the registered workspace.
    Pr(pull::Pull),
    /// Track GitHub issues for the registered worktree.
    Issue(issue::Issues),
    /// Inspect and update the index of a registered local Git worktree.
    Git(git::Git),
    /// Work with issues and merge requests of a registered GitLab.com worktree.
    Gitlab(gitlab::Gitlab),
    /// Read and update issues on the configured Jira Cloud site.
    Jira(jira::Options),
    /// Work with issues and teams in the selected Linear account.
    Linear {
        /// Select a registered checkout for account selection. Defaults to the current directory.
        #[arg(long, global = true)]
        worktree: Option<PathBuf>,
        #[command(subcommand)]
        action: linear::Action,
    },
    /// Manage local v2 theme packs and headless worker plugins.
    #[command(subcommand)]
    Plugin(Plugin),
    /// List and select desktop color themes.
    #[command(subcommand)]
    Theme(ThemeAction),
    /// Inspect Git status or a bounded patch for a local workspace.
    Changes {
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
        /// Show the unstaged patch.
        #[arg(long, conflicts_with = "staged")]
        diff: bool,
        /// Show the staged patch.
        #[arg(long)]
        staged: bool,
    },
    /// Discover or start agent CLIs on this machine.
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Register and inspect projects on this machine.
    #[command(subcommand)]
    Repo(Repo),
    /// List registered projects.
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Inspect or create local workspaces.
    #[command(subcommand)]
    Worktree(Worktree),
    /// Launch a foreground shell or executable in a registered workspace.
    Exec {
        /// Workspace path, or "active" for the workspace enclosing the current directory.
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
        /// Program and arguments, after --. Omit to use your shell.
        #[arg(last = true, value_name = "COMMAND")]
        argv: Vec<OsString>,
    },
}

#[derive(Subcommand)]
enum ProfileAction {
    Import {
        #[arg(long)]
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum EnvironmentAction {
    List,
    Add {
        name: String,
        #[arg(long)]
        pairing_file: PathBuf,
        #[arg(long)]
        ssh: Option<String>,
    },
    Remove {
        name: String,
    },
    Inspect {
        name: String,
        #[arg(value_enum)]
        query: RemoteQuery,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum RemoteQuery {
    Activity,
    Status,
    Repositories,
    Worktrees,
}

#[derive(Subcommand)]
enum Plugin {
    /// Install or invoke a local JavaScript worker in the embedded runtime.
    #[command(subcommand)]
    Worker(worker::Action),
    List,
    Install {
        #[arg(long)]
        path: PathBuf,
    },
    Remove {
        #[arg(long)]
        plugin: String,
    },
}
#[derive(Subcommand)]
enum ThemeAction {
    List,
    Use {
        #[arg(long)]
        id: String,
    },
    Reset,
}

#[derive(Subcommand)]
enum ProjectAction {
    List,
}

#[derive(Subcommand)]
enum AgentCommand {
    /// List supported agents with a native executable on PATH.
    Installed,
    /// Start an installed agent on the caller's terminal.
    Launch {
        #[arg(long)]
        agent: String,
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
        #[arg(long, allow_hyphen_values = true)]
        prompt: Option<String>,
    },
}

#[derive(Subcommand)]
enum Repo {
    /// Import local project paths and names from an upstream repo list JSON export.
    Import {
        #[arg(long)]
        file: PathBuf,
    },
    /// Register a Git checkout or ordinary folder.
    Add {
        #[arg(long)]
        path: PathBuf,
        #[arg(long, value_enum, default_value = "git")]
        kind: Kind,
    },
    List,
    /// Look up a project by its registered path.
    Show {
        #[arg(long)]
        repo: PathBuf,
    },
    /// Forget a project, keeping its directory and Git worktrees on disk.
    Remove {
        #[arg(long)]
        repo: PathBuf,
    },
}

#[derive(ValueEnum, Clone, Copy)]
enum Kind {
    Git,
    Folder,
}

#[derive(Subcommand)]
enum Worktree {
    /// List workspaces. Optionally restrict to one registered project path.
    List {
        #[arg(long)]
        repo: Option<PathBuf>,
        /// Show archived workspaces.
        #[arg(long)]
        archived: bool,
    },
    /// Hide a linked worktree from active lists, preserving all files.
    Archive {
        #[arg(long)]
        worktree: PathBuf,
    },
    /// Return a linked worktree to active lists.
    Restore {
        #[arg(long)]
        worktree: PathBuf,
    },
    /// Print the workspace enclosing the current directory.
    Current,
    /// Look up an exact workspace by path.
    Show {
        #[arg(long)]
        worktree: PathBuf,
    },
    /// Create a linked Git worktree and a new branch from the project's HEAD.
    Create {
        /// Registered project path. Defaults to the current workspace's project.
        #[arg(long)]
        repo: Option<PathBuf>,
        /// New Git branch name.
        #[arg(long)]
        name: String,
        /// Directory for the new checkout. Defaults to this fork's worktrees directory.
        #[arg(long)]
        path: Option<PathBuf>,
    },
}

fn print<T: Serialize>(
    json: bool,
    field: &str,
    value: &T,
    labels: impl IntoIterator<Item = impl std::fmt::Display>,
) -> io::Result<()> {
    use io::Write;
    let mut out = io::stdout().lock();
    if json {
        // Serialize before emitting the envelope so a serialization error cannot leave partial JSON.
        let payload = serde_json::to_value(value)?;
        serde_json::to_writer(&mut out, &json!({"ok": true, "result": {field: payload}}))?;
        writeln!(out)
    } else {
        for label in labels {
            writeln!(out, "{label}")?;
        }
        Ok(())
    }
}

fn repo_at(store: &Store, path: &Path) -> io::Result<Project> {
    store.get(path)
}

fn scan(project: &Project) -> io::Result<Vec<Workspace>> {
    if !project.path.try_exists()? {
        return Ok(Vec::new());
    }
    workspaces(project)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", project.path.display())))
}

fn catalog(
    store: &Store,
    projects: Vec<Project>,
    archived: bool,
) -> io::Result<Vec<(Project, Workspace)>> {
    let mut entries = Vec::new();
    for project in projects {
        if !project.path.try_exists()? {
            continue;
        }
        for workspace in store.workspaces(&project, archived)? {
            entries.push((project.clone(), workspace));
        }
    }
    Ok(entries)
}

fn resolve_workspace(store: &Store, selector: &Path) -> io::Result<(Project, Workspace)> {
    let current = selector == Path::new("active") || selector == Path::new("current");
    let path = if current {
        canonical_path(&env::current_dir()?)?
    } else {
        // A raw path remains usable with non-Unicode names.
        let path = selector
            .to_str()
            .and_then(|s| s.strip_prefix("path:"))
            .map(Path::new)
            .unwrap_or(selector);
        canonical_path(path)?
    };
    let mut matches = Vec::new();
    let mut failed_owner = None;
    for project in store.list()? {
        let rows = match scan(&project) {
            Ok(rows) => rows,
            Err(error) => {
                if path.starts_with(&project.path) {
                    let depth = project.path.components().count();
                    if failed_owner
                        .as_ref()
                        .is_none_or(|(prior, _)| depth > *prior)
                    {
                        failed_owner = Some((depth, error));
                    }
                }
                continue;
            }
        };
        for workspace in rows {
            if (current && path.starts_with(&workspace.path)) || path == workspace.path {
                matches.push((project.clone(), workspace));
            }
        }
    }
    matches.sort_by_key(|(_, w)| w.path.components().count());
    if let Some((depth, error)) = failed_owner
        && matches
            .last()
            .is_none_or(|(_, w)| depth >= w.path.components().count())
    {
        return Err(error);
    }
    let (project, workspace) = matches.pop().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("No registered workspace for {}", path.display()),
        )
    })?;
    if matches
        .last()
        .is_some_and(|(_, other)| other.path == workspace.path)
    {
        return Err(io::Error::other(format!(
            "Multiple registered projects own {}",
            workspace.path.display()
        )));
    }
    Ok((project, workspace))
}

fn account_checkout(store: &Store, worktree: Option<&Path>) -> io::Result<PathBuf> {
    let Some(selector) = worktree else {
        return Ok(PathBuf::from("."));
    };
    let (project, workspace) = resolve_workspace(store, selector)?;
    if project.kind != ProjectKind::Git {
        return Err(io::Error::other(
            "Select a registered Git worktree for repository account selection",
        ));
    }
    Ok(workspace.path)
}

fn run(cli: Cli) -> io::Result<i32> {
    let store = Store::open_default()?;
    let launch = |worktree: &Path, argv: &[OsString]| {
        if cli.json {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--json is unavailable for foreground processes",
            ));
        }
        orca_terminal::run_foreground(&resolve_workspace(&store, worktree)?.1.path, argv)
    };
    match cli.command {
        Command::Account(action) => account::run(&store, action, cli.json)?,
        Command::Profile(ProfileAction::Import { file }) => {
            let data = store.import_profile(io::BufReader::new(std::fs::File::open(file)?))?;
            let summary = format!(
                "{} added, {} already present, {} remote, {} missing, {} worktrees archived, {} archived folders skipped",
                data.projects.added,
                data.projects.existing,
                data.projects.remote,
                data.missing_paths,
                data.archived_worktrees,
                data.skipped_archived_folders
            );
            print(cli.json, "import", &data, [summary])?;
        }
        Command::Environment(action) => match action {
            EnvironmentAction::List => {
                let envs = store.environments()?;
                print(cli.json, "environments", &envs, envs.keys())?;
            }
            EnvironmentAction::Add {
                name,
                pairing_file,
                ssh,
            } => {
                if ssh
                    .as_deref()
                    .is_some_and(|s| !orca_remote::ssh::valid_alias(s))
                {
                    return Err(io::Error::other("Invalid SSH host alias"));
                }
                let host_key = orca_remote::Offer::read_file(&pairing_file)
                    .map_err(io::Error::other)?
                    .pinned_host_key();
                store.add_environment(
                    &name,
                    orca_workspace::Environment {
                        pairing_file,
                        host_key,
                        ssh,
                    },
                )?;
                print(cli.json, "added", &name, [&name])?;
            }
            EnvironmentAction::Remove { name } => {
                store.remove_environment(&name)?;
                print(cli.json, "removed", &name, [&name])?;
            }
            EnvironmentAction::Inspect { name, query } => {
                let env = store
                    .environments()?
                    .remove(&name)
                    .ok_or_else(|| io::Error::other("Unknown environment"))?;
                let offer =
                    orca_remote::Offer::read_file(&env.pairing_file).map_err(io::Error::other)?;
                if offer.pinned_host_key() != env.host_key {
                    return Err(io::Error::other(
                        "Saved host key does not match the access link",
                    ));
                }
                let q = match query {
                    RemoteQuery::Status => orca_remote::Query::Status,
                    RemoteQuery::Repositories => orca_remote::Query::Repositories,
                    RemoteQuery::Worktrees => orca_remote::Query::Worktrees,
                    RemoteQuery::Activity => orca_remote::Query::Activity,
                };
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let reply = rt
                    .block_on(async {
                        if let Some(alias) = env.ssh {
                            orca_remote::ssh::inspect_via_ssh(&alias, offer, q).await
                        } else {
                            orca_remote::inspect(offer, q).await
                        }
                    })
                    .map_err(io::Error::other)?;
                serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
                println!();
                return Ok(if reply["ok"] == true { 0 } else { 1 });
            }
        },
        Command::Git(action) => action.run(&store, cli.json)?,
        Command::Gitlab(action) => action.run(&store, cli.json)?,
        Command::Jira(options) => jira::run(&store, options, cli.json)?,
        Command::Linear { worktree, action } => linear::run(
            action,
            &account_checkout(&store, worktree.as_deref())?,
            cli.json,
        )?,
        Command::Issue(issues) => issues.run(&store, cli.json)?,
        Command::Pr(pull) => {
            let (project, ws) = resolve_workspace(&store, &pull.worktree)?;
            if project.kind != ProjectKind::Git {
                return Err(io::Error::other("Pull requests require a Git project"));
            }
            pull.run(&ws.path, cli.json)?;
        }
        Command::Plugin(Plugin::Worker(action)) => worker::run(&store, action, cli.json)?,
        Command::Plugin(Plugin::Install { path }) => {
            let key = store.install_theme_pack(&path)?;
            print(cli.json, "plugin", &key, [&key])?;
        }
        Command::Plugin(Plugin::Remove { plugin }) => {
            store.remove_theme_pack(&plugin)?;
            print(cli.json, "removed", &plugin, [&plugin])?;
        }
        Command::Plugin(Plugin::List) => {
            let appearance = store.appearance()?;
            print(
                cli.json,
                "plugins",
                &appearance.packs,
                appearance.packs.keys(),
            )?;
        }
        Command::Theme(action) => {
            let appearance = match action {
                ThemeAction::Use { id } => store.select_theme(Some(&id))?,
                ThemeAction::Reset => store.select_theme(None)?,
                ThemeAction::List => store.appearance()?,
            };
            let mut rows = Vec::new();
            for (pack, data) in &appearance.packs {
                for (key, theme) in &data.themes {
                    let id = format!("{pack}/{key}");
                    let active = appearance.selected.as_deref() == Some(&id);
                    rows.push(json!({"id":id,"title":theme.title,"selected":active}));
                }
            }
            print(
                cli.json,
                "themes",
                &rows,
                rows.iter().map(|r| {
                    format!(
                        "{} {}",
                        if r["selected"] == true { "*" } else { " " },
                        r["id"].as_str().unwrap()
                    )
                }),
            )?;
        }
        Command::Changes {
            worktree,
            diff,
            staged,
        } => {
            let (project, workspace) = resolve_workspace(&store, &worktree)?;
            if project.kind != ProjectKind::Git {
                return Err(io::Error::other("Changes requires a Git project"));
            }
            let view = if staged {
                ChangeView::Staged
            } else if diff {
                ChangeView::Unstaged
            } else {
                ChangeView::Summary
            };
            let changes = read_changes(&workspace.path, view)?;
            if !cli.json && changes.truncated {
                eprintln!("orca: showing the first 256 KiB");
            }
            print(
                cli.json,
                "changes",
                &changes,
                [changes.text.trim_end_matches('\n')],
            )?;
        }
        Command::Agent(AgentCommand::Installed) => {
            let available = agents::installed();
            print(
                cli.json,
                "agents",
                &available,
                available.iter().map(|a| a.id),
            )?;
        }
        Command::Agent(AgentCommand::Launch {
            agent,
            worktree,
            prompt,
        }) => {
            let available = agents::installed()
                .into_iter()
                .find(|a| a.id == agent)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("Agent '{agent}' unavailable. See 'orca agent installed'."),
                    )
                })?;
            return launch(&worktree, &available.argv(prompt.as_deref())?);
        }
        Command::Exec { worktree, argv } => return launch(&worktree, &argv),
        Command::Repo(Repo::List)
        | Command::Project {
            action: ProjectAction::List,
        } => {
            let projects = store.list()?;
            let field = if matches!(cli.command, Command::Repo(_)) {
                "repos"
            } else {
                "projects"
            };
            print(
                cli.json,
                field,
                &projects,
                projects.iter().map(|p| p.path.display()),
            )?;
        }
        Command::Repo(Repo::Import { file }) => {
            let input = std::fs::File::open(file)?;
            let report = store.import_repos(io::BufReader::new(input))?;
            let summary = format!(
                "Added {}, already registered {}, remote entries skipped {}",
                report.added, report.existing, report.remote
            );
            print(cli.json, "import", &report, [summary])?;
        }
        Command::Repo(action) => {
            let project = match action {
                Repo::Add { path, kind } => store.add_as(
                    &path,
                    match kind {
                        Kind::Git => ProjectKind::Git,
                        Kind::Folder => ProjectKind::Folder,
                    },
                )?,
                Repo::Show { repo } => repo_at(&store, &repo)?,
                Repo::Remove { repo } => store.remove(&repo)?,
                Repo::List | Repo::Import { .. } => unreachable!(),
            };
            print(cli.json, "repo", &project, [project.path.display()])?;
        }
        Command::Worktree(Worktree::List { repo, archived }) => {
            let rows = match repo {
                Some(path) => store.workspaces(&repo_at(&store, &path)?, archived)?,
                None => catalog(&store, store.list()?, archived)?
                    .into_iter()
                    .map(|(_, w)| w)
                    .collect(),
            };
            print(
                cli.json,
                "worktrees",
                &rows,
                rows.iter().map(|w| w.path.display()),
            )?;
        }
        Command::Worktree(
            Worktree::Archive { ref worktree } | Worktree::Restore { ref worktree },
        ) => {
            let archive = matches!(cli.command, Command::Worktree(Worktree::Archive { .. }));
            let (project, w) = resolve_workspace(&store, worktree)?;
            let w = store.set_archived(&project, &w.path, archive)?;
            print(cli.json, "worktree", &w, [w.path.display()])?;
        }
        Command::Worktree(action) => {
            let workspace = match action {
                Worktree::Current => resolve_workspace(&store, Path::new("active"))?.1,
                Worktree::Show { worktree } => resolve_workspace(&store, &worktree)?.1,
                Worktree::Create { repo, name, path } => {
                    let project = match repo {
                        Some(path) => repo_at(&store, &path)?,
                        None => resolve_workspace(&store, Path::new("active"))?.0,
                    };
                    let worktree = store.create_worktree(&project, &name, path.as_deref())?;
                    if let Err(e) = worker::workspace_created(&store, &project, &worktree) {
                        eprintln!("orca: worktree created, plugin event delivery failed: {e}");
                    }
                    worktree
                }
                Worktree::List { .. } | Worktree::Archive { .. } | Worktree::Restore { .. } => {
                    unreachable!()
                }
            };
            print(cli.json, "worktree", &workspace, [workspace.path.display()])?;
        }
    }
    Ok(0)
}

fn main() {
    let cli = Cli::parse();
    let json = cli.json;
    let code = run(cli).unwrap_or_else(|error| {
        if json {
            eprintln!(
                "{}",
                json!({"ok": false, "error": {"message": error.to_string()}})
            );
        } else {
            eprintln!("orca: {error}");
        }
        1
    });
    std::process::exit(code);
}
