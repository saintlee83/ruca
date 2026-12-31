mod account;
mod artifact;
mod automation;
mod body;
mod cleanup;
mod composio;
mod desktop;
mod doctor;
mod folder;
mod git;
mod gitlab;
mod google;
mod groups;
mod issue;
mod jira;
mod linear;
mod migration;
mod plugin_catalog;
mod ports;
mod pull;
mod references;
mod repo_settings;
mod review;
#[cfg(test)]
mod skill_text;
mod skills;
mod worker;
mod worktree_caller;
use clap::{Parser, Subcommand, ValueEnum};
use ruca_terminal::agents;
use ruca_workspace::{
    ChangeView, Project, ProjectKind, Store, Workspace, canonical_path, checkouts,
    index::remote::Online, read_changes,
};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    name = "ruca",
    version,
    about = "Work with local ruca projects and their workspaces"
)]
struct Cli {
    /// Print structured output for catalog commands.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum FilesAction {
    /// Copy selected local paths into an existing destination directory without overwriting entries.
    Import {
        #[arg(long)]
        worktree: PathBuf,
        /// Directory relative to the selected worktree.
        #[arg(long, default_value = ".")]
        dest: PathBuf,
        /// Repeat for each file or directory, in the order it should be imported.
        #[arg(long, required = true)]
        source: Vec<PathBuf>,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Start the desktop app without taking the focus, or show the one that is running. On Linux
    /// a minimized window takes the focus when it is shown, or stays minimized under Wayland.
    Open,
    /// Open files and diffs as tabs in the running desktop app.
    #[command(subcommand)]
    File(desktop::FileAction),
    /// Open, list, read and act on the terminals of the running desktop app, also in workspaces it
    /// has not opened since it started. Reading and waiting need no running app.
    #[command(subcommand)]
    Terminal(desktop::TerminalAction),
    /// Propose a message to a target mentioned in this desktop window.
    #[command(subcommand)]
    Orchestration(desktop::Orchestration),
    /// List, create, edit and run automations: prompts for an agent on a schedule. What is created
    /// or edited here stays off until the user switches it on in Ruca's window.
    #[command(subcommand, visible_alias = "automations")]
    Automation(automation::Action),
    /// Import local files and directories into a registered checkout.
    #[command(subcommand)]
    Files(FilesAction),
    /// Inspect saved plain folders and their current paths.
    #[command(subcommand)]
    Folder(folder::Action),
    /// Plan branch stacks and open reviews for published branches on GitHub or GitLab.
    Review(review::Options),
    /// Publish and revoke worktree documents for explicitly paired readers.
    Artifact(artifact::Options),
    /// Inspect development servers belonging to the selected registered workspace.
    Ports(ports::Options),
    /// Review archived workspace and session disk usage.
    #[command(subcommand)]
    Cleanup(cleanup::Action),
    /// Show lifetime provider process and created-review totals for this profile.
    Stats,
    /// Inspect tools, host capabilities, and an optional registered checkout.
    Doctor {
        #[arg(long)]
        worktree: Option<PathBuf>,
    },
    /// Attach issue or review URLs to local workspaces and find them across projects.
    #[command(subcommand, visible_alias = "references")]
    Reference(references::Action),
    /// Select named GitHub, GitLab, Linear or Jira credential environments.
    #[command(subcommand)]
    Account(account::Action),
    /// Import existing projects, folders, and on-disk worktree archive flags.
    #[command(subcommand)]
    Profile(ProfileAction),
    /// Verify or import an offline orcad migration.
    #[command(subcommand)]
    Migration(migration::Migration),
    /// Save named direct or SSH-backed remote runtimes.
    #[command(subcommand)]
    Environment(EnvironmentAction),
    /// Read and review GitHub pull requests for the registered workspace.
    Pr(pull::Pull),
    /// Track GitHub issues for the registered worktree.
    Issue(issue::Issues),
    /// Inspect and update the index of a registered local Git worktree.
    Git(git::Git),
    /// Work with issues and merge requests on the selected GitLab instance.
    Gitlab(gitlab::Gitlab),
    /// Read and update issues on the configured Jira Cloud site.
    Jira(jira::Options),
    /// Discover Composio tools, inspect private connections or request a hosted sign-in link.
    Composio(composio::Options),
    /// Use Google Workspace APIs with an explicit OAuth access token.
    Google(google::Options),
    /// Work with issues and teams in the selected Linear account.
    Linear {
        /// Select a registered checkout for account selection. Defaults to the current directory.
        #[arg(long, global = true)]
        worktree: Option<PathBuf>,
        #[command(subcommand)]
        action: linear::Action,
    },
    /// Inspect and manage skill bundles for an active registered workspace.
    Skills(skills::Skills),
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
    /// Read or change this host's PR check timer settings, effective for running hosts.
    GithubCheckRefresh {
        #[arg(long)]
        cadence: Option<ruca_workspace::github::checks::refresh::Cadence>,
        /// Allow timer reads to reuse a result while provider-only revocations or pushes may be unseen (0-60 seconds).
        #[arg(long,value_parser=clap::value_parser!(u8).range(0..=60))]
        reuse_seconds: Option<u8>,
    },
    Import {
        #[arg(long)]
        file: PathBuf,
    },
}

#[derive(Subcommand)]
enum EnvironmentAction {
    List,
    /// Search concrete aliases in the local OpenSSH configuration and its Include files.
    SshConfig {
        #[arg(long)]
        config: Option<PathBuf>,
        /// Inspect static Host patterns, defaults and conditional Include files for this alias.
        #[arg(long, conflicts_with = "query")]
        alias: Option<String>,
        #[arg(long, default_value = "")]
        query: String,
    },
    /// Read or change an SSH destination's display label while keeping its ID.
    Label {
        name: String,
        label: Option<String>,
    },
    /// List a directory using the saved SSH login, including hidden files.
    Browse {
        name: String,
        #[arg(default_value = "~")]
        path: String,
        /// Use Windows PowerShell on the remote host.
        #[arg(long)]
        windows: bool,
    },
    Show {
        name: String,
    },
    Edit {
        name: String,
        #[arg(long)]
        rename: Option<String>,
        #[arg(long)]
        pairing_file: Option<PathBuf>,
        #[arg(long, conflicts_with = "direct")]
        ssh: Option<String>,
        #[arg(long)]
        direct: bool,
    },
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
    /// Review offline v2 catalogs and verify catalogued worker packages.
    #[command(subcommand)]
    Catalog(plugin_catalog::Action),
    /// Show or change whether installed plugins can run or contribute themes in this profile.
    System {
        #[arg(value_enum, default_value_t = PluginSystem::Status)]
        action: PluginSystem,
    },
    /// Install or invoke a local JavaScript worker in the embedded runtime.
    #[command(subcommand)]
    Worker(worker::Action),
    /// Show the enabled state and contributions of an installed pack.
    Status {
        plugin: String,
        #[arg(long, value_enum)]
        kind: Option<worker::Kind>,
    },
    /// List retained worker outcomes or clear its history; a cursor selects only later entries.
    Logs {
        plugin: String,
        #[arg(long, conflicts_with = "clear")]
        after: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Re-snapshot an installed worker from its saved source directory.
    Refresh {
        plugin: String,
        #[arg(long)]
        approve: Option<String>,
    },
    /// Inspect a local package directory or an installed pack, including worker approval details.
    Inspect {
        target: String,
        #[arg(long, value_enum)]
        kind: Option<worker::Kind>,
    },
    /// Allow an installed pack to contribute. Re-enabling a worker needs its inspected snapshot hash.
    Enable {
        plugin: String,
        #[arg(long, value_enum)]
        kind: Option<worker::Kind>,
        #[arg(long)]
        approve: Option<String>,
    },
    /// Stop all commands, events or theme contributions from this installed pack.
    Disable {
        plugin: String,
        #[arg(long, value_enum)]
        kind: Option<worker::Kind>,
    },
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
#[derive(Clone, Copy, ValueEnum)]
enum PluginSystem {
    Status,
    Enable,
    Disable,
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
    /// Organize registered checkouts or import repositories from a local folder.
    #[command(subcommand)]
    Group(groups::Action),
}

#[derive(Subcommand)]
enum AgentCommand {
    /// Show or update the profile's default and disabled choices in terminal agent pickers.
    Preferences {
        /// An agent ID, blank for a shell, or auto for automatic selection.
        #[arg(long)]
        default: Option<String>,
        #[arg(long)]
        enable: Vec<String>,
        #[arg(long)]
        disable: Vec<String>,
    },
    /// Run the selected installed native launcher with --version.
    Version { agent: String },
    /// List supported agents with a native executable on PATH.
    Installed,
    /// Start an installed agent on the caller's terminal.
    Launch {
        /// Choose an agent explicitly, or omit it to use this profile's picker settings.
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
        #[arg(long, allow_hyphen_values = true)]
        prompt: Option<String>,
    },
}

#[derive(Subcommand)]
enum Repo {
    /// Manage per-repository base refs and named sparse checkout directory selections.
    Settings(repo_settings::Options),
    /// Set the catalog order. Supply every registered project once.
    Reorder {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Import local project paths and names from an upstream repo list JSON export.
    Import {
        #[arg(long)]
        file: PathBuf,
    },
    /// Create and register a new Git repository (with an initial commit) or an ordinary folder.
    Create {
        /// Exact destination, including the new directory name.
        #[arg(long, required_unless_present = "name", conflicts_with = "name")]
        path: Option<PathBuf>,
        /// Create this directory below the saved project parent.
        #[arg(long, required_unless_present = "path")]
        name: Option<String>,
        #[arg(long, value_enum, default_value = "git")]
        kind: Kind,
    },
    /// Read, set, or reset the host's suggested parent for new projects.
    DefaultCreateParent {
        #[arg(long, conflicts_with = "reset")]
        set: Option<PathBuf>,
        #[arg(long)]
        reset: bool,
    },
    /// Clone a local, HTTPS or SSH repository into a new directory and register it.
    Clone {
        #[arg(long)]
        url: String,
        #[arg(
            long,
            required_unless_present = "destination",
            conflicts_with = "destination"
        )]
        path: Option<PathBuf>,
        #[arg(long, required_unless_present = "path")]
        destination: Option<PathBuf>,
        #[arg(long, requires = "destination")]
        folder_name: Option<String>,
    },
    /// Check a clone directory and suggest a free name on conflict.
    CheckCloneTarget {
        #[arg(long)]
        url: String,
        #[arg(long)]
        destination: PathBuf,
        #[arg(long)]
        folder_name: Option<String>,
    },
    /// Check a proposed destination without creating a directory.
    CheckTarget {
        #[arg(long)]
        path: PathBuf,
    },
    /// Rename a registered project in the shared catalog.
    Rename {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        name: String,
    },
    /// Register a Git checkout, a bare repository or an ordinary folder.
    Add {
        #[arg(long)]
        path: PathBuf,
        #[arg(long, value_enum, default_value = "git")]
        kind: Kind,
    },
    List {
        /// Omit projects marked hidden without unregistering them.
        #[arg(long)]
        visible_only: bool,
    },
    /// Inspect or change project visibility without touching the checkout.
    Visibility {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long, conflicts_with = "show")]
        hide: bool,
        #[arg(long)]
        show: bool,
    },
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
    /// List generated names reserved in this project’s managed checkout directory.
    RetiredNames {
        #[arg(long)]
        repo: PathBuf,
    },
    /// Pin a worktree creation base, optionally fetching one branch from a configured remote.
    PrepareBase {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        base: Option<String>,
        #[arg(long, requires = "base")]
        remote: Option<String>,
        /// Refresh an inferred remote-tracking branch and report whether a cached commit was used.
        #[arg(long, conflicts_with = "remote")]
        refresh: bool,
    },
    /// List this user's processes with a working directory inside the checkout (Unix lsof).
    Ps {
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
    },
    /// Inspect the retained copies of a managed checkout, or restore an interrupted removal before its catalog commit.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    RemovalRecovery {
        #[arg(long)]
        instance: ruca_sessions::Uuid,
        #[arg(long)]
        restore_interrupted: bool,
    },
    /// Show instance-bound Git lineage in the runtime response format.
    LineageList {
        #[arg(long)]
        repo: PathBuf,
    },
    /// Publish an active Git checkout's instance identity for caller lookup and new interactive sessions.
    PublishCallerIdentity {
        #[arg(long)]
        worktree: PathBuf,
    },
    /// Inspect the parent inferred from this caller's environment, terminal or current directory.
    ResolveCallerParent {
        #[arg(long)]
        repo: PathBuf,
        #[command(flatten)]
        context: ruca_remote::CallerContext,
    },
    /// Show explicit parent-child links for a registered project.
    Lineage {
        #[arg(long)]
        repo: PathBuf,
    },
    /// Set or clear the parent of a linked worktree in the same project.
    SetParent {
        #[arg(long)]
        worktree: PathBuf,
        #[arg(long, conflicts_with = "clear", required_unless_present = "clear")]
        parent: Option<PathBuf>,
        #[arg(long)]
        clear: bool,
    },
    /// Inspect the current checkout, uncommitted files and dependent worktrees before removal.
    PreviewRemoval {
        #[arg(long)]
        worktree: PathBuf,
        /// Return the physical linked checkouts under this path, deepest first.
        #[arg(long)]
        nested: bool,
    },
    /// Physically reclaim the selected clean managed checkout and keep its branch and records.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    ArchiveCheckout {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        worktree: PathBuf,
        #[arg(long)]
        expect_head: String,
    },
    /// Show one physical checkout archive, including the exact paths of an interrupted operation.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    ArchiveStatus {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        worktree: PathBuf,
    },
    /// Recreate a physically archived checkout at its original path from the preserved local branch.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    RestoreCheckout {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        worktree: PathBuf,
    },
    /// Remove a clean linked checkout with the exact reviewed HEAD, retaining its Git branch.
    /// The project's archive script does not run. Refuses when commits are only in the
    /// checkout's own log, which goes with it.
    Remove {
        #[arg(long)]
        worktree: PathBuf,
        #[arg(long)]
        expect_head: String,
    },
    /// Show or edit the local workspace label, notes, status, ordering and sidebar flags.
    Metadata {
        #[arg(long, default_value = "active")]
        worktree: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        comment: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        pinned: Option<bool>,
        #[arg(long)]
        unread: Option<bool>,
        #[arg(long, allow_hyphen_values = true)]
        order: Option<i64>,
    },
    /// Save this ordered list of active local Git worktrees, from first to last.
    Reorder {
        #[arg(long, required = true)]
        worktree: Vec<PathBuf>,
    },
    /// Remember a workspace as the explicit "selected" target.
    Activate {
        #[arg(long)]
        worktree: PathBuf,
    },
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
        /// Start from this local ref instead of the repository default.
        #[arg(long)]
        base: Option<String>,
        /// Refresh the selected base and create from the exact resolved commit.
        #[arg(long)]
        refresh_base: bool,
        /// Apply a named sparse directory selection to the new worktree.
        #[arg(long)]
        sparse_preset: Option<String>,
        /// New Git branch name. Omit to allocate and retain a generated name.
        #[arg(long)]
        name: Option<String>,
        /// Explicit destination for a manually named checkout.
        #[arg(long, requires = "name")]
        path: Option<PathBuf>,
        /// Select an exact active Git parent in the same repository.
        #[arg(long, conflicts_with = "no_parent")]
        parent_worktree: Option<String>,
        /// Deliberately create without a parent.
        #[arg(long)]
        no_parent: bool,
        #[command(flatten)]
        context: ruca_remote::CallerContext,
    },
}

impl From<Kind> for ProjectKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Git => Self::Git,
            Kind::Folder => Self::Folder,
        }
    }
}

/// The reader of standard output closed it, as `head` does.
#[derive(Debug)]
struct ReaderGone;
impl std::fmt::Display for ReaderGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Standard output was closed")
    }
}
impl std::error::Error for ReaderGone {}

/// Standard output that tells `main` when its reader is gone. Every command writes through it.
struct Stdout(io::StdoutLock<'static>);
fn stdout() -> Stdout {
    Stdout(io::stdout().lock())
}
fn reader_gone(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::BrokenPipe {
        io::Error::new(error.kind(), ReaderGone)
    } else {
        error
    }
}
impl io::Write for Stdout {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes).map_err(reader_gone)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush().map_err(reader_gone)
    }
}

/// Opens a file the user named, and names it if that fails.
fn open(path: &Path) -> io::Result<std::fs::File> {
    std::fs::File::open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

fn print<T: Serialize>(
    json: bool,
    field: &str,
    value: &T,
    labels: impl IntoIterator<Item = impl std::fmt::Display>,
) -> io::Result<()> {
    use io::Write;
    let mut out = stdout();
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

/// The reference and the commit of a base after a fetch, and how that went. Says why, if an older
/// copy has to do.
fn refreshed_base(
    store: &Store,
    repo: &Path,
    base: Option<&str>,
) -> io::Result<(String, String, &'static str)> {
    let (reference, commit, status, failed) =
        store.refresh_worktree_base(repo, base, None, &Online::of_command())?;
    if let Some(error) = failed {
        eprintln!(
            "ruca: remote refresh failed. Using cached {reference} at {commit}. {}",
            ruca_workspace::index::remote::brief(&error)
        );
    }
    Ok((reference, commit, status))
}

fn unnamed(path: &Path) -> String {
    format!(
        "{}: its path is not valid UTF-8. Move it with `git worktree move` to use it in Ruca.",
        path.display()
    )
}

fn scan(project: &Project) -> io::Result<(Vec<Workspace>, Vec<PathBuf>)> {
    if !project.path.try_exists()? {
        return Ok(Default::default());
    }
    checkouts(project)
        .map(|(rows, unnamed, _)| (rows, unnamed))
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", project.path.display())))
}

fn listed(store: &Store, project: &Project, archived: bool) -> io::Result<Vec<Workspace>> {
    let (active, hidden, left_out) = store.checkouts(project)?;
    let rows = if archived { hidden } else { active };
    for path in left_out.unnamed {
        eprintln!("ruca: left out {}", unnamed(&path));
    }
    Ok(rows)
}

fn catalog(
    store: &Store,
    projects: Vec<Project>,
    archived: bool,
) -> io::Result<Vec<(Project, Workspace)>> {
    let mut entries = Vec::new();
    for project in projects {
        let rows = match project.path.try_exists() {
            Ok(true) => listed(store, &project, archived),
            Ok(false) => continue,
            Err(e) => Err(e),
        };
        match rows {
            Ok(rows) => entries.extend(rows.into_iter().map(|w| (project.clone(), w))),
            Err(e) => eprintln!("ruca: left out {}: {e}", project.path.display()),
        }
    }
    Ok(entries)
}

/// As in the desktop: only after the checkout is gone, so a refused removal leaves them running.
fn stop_sessions(store: &Store, checkout: &Path) -> io::Result<()> {
    if !store.profile_dir().join("sessions").try_exists()? {
        return Ok(());
    }
    let sessions = ruca_sessions::Store::at(store.profile_dir())?;
    let mut result = Ok(());
    for info in sessions.list()? {
        // One that cannot be stopped does not keep the others running.
        if let Some(why) = info.unplaced_reason() {
            result = result.and(Err(io::Error::other(why)));
        } else if ruca_workspace::simplified_path(&info.cwd).starts_with(checkout) {
            result = result.and(sessions.open(info.id).and_then(|s| s.stop()));
        }
    }
    result
}

fn resolve_workspace(store: &Store, selector: &Path) -> io::Result<(Project, Workspace)> {
    if selector == Path::new("selected") {
        return store.selected_workspace();
    }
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
        canonical_path(path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?
    };
    let mut matches = Vec::new();
    let mut failed_owner = None;
    let mut fail = |owner: &Path, error| {
        let depth = owner.components().count();
        if path.starts_with(owner)
            && failed_owner
                .as_ref()
                .is_none_or(|(prior, _)| depth > *prior)
        {
            failed_owner = Some((depth, error));
        }
    };
    for project in store.list()? {
        let rows = match scan(&project) {
            Ok((rows, left_out)) => {
                for path in left_out {
                    fail(&path, io::Error::other(unnamed(&path)));
                }
                rows
            }
            Err(error) => {
                fail(&project.path, error);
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

fn ssh_target(store: &Store, name: &str) -> io::Result<String> {
    store
        .environments()?
        .remove(name)
        .ok_or_else(|| io::Error::other("Unknown environment"))?
        .ssh
        .ok_or_else(|| io::Error::other("Select an environment with an SSH login"))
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
        ruca_terminal::run_foreground(&resolve_workspace(&store, worktree)?.1.path, argv)
    };
    match cli.command {
        Command::Open => desktop::open(&store, cli.json)?,
        Command::File(action) => desktop::file(&store, action, cli.json)?,
        Command::Automation(action) => automation::run(&store, action, cli.json)?,
        Command::Terminal(action) => desktop::terminal(&store, action, cli.json)?,
        Command::Orchestration(action) => desktop::orchestration(&store, action, cli.json)?,
        Command::Files(FilesAction::Import {
            worktree,
            dest,
            source,
        }) => {
            #[cfg(windows)]
            let private_stage = Some(cap_std::fs::Dir::open_ambient_dir(
                ruca_sessions::owner_directory(&store.profile_dir().join("file-import-staging"))?,
                cap_std::ambient_authority(),
            )?);
            #[cfg(not(windows))]
            let private_stage = None;
            let results = store.import_files(&worktree, &dest, &source, private_stage.as_ref())?;
            print(
                cli.json,
                "results",
                &results,
                results.iter().map(|r| r.label()),
            )?;
            if !results
                .iter()
                .all(|r| matches!(r, ruca_workspace::file_import::Item::Imported { .. }))
            {
                return Ok(1);
            }
        }
        Command::Folder(a) => folder::run(&store, a, cli.json)?,
        Command::Artifact(options) => options.run(&store, cli.json)?,
        Command::Reference(action) => references::run(&store, action, cli.json)?,
        Command::Ports(opts) => opts.run(&store, cli.json)?,
        Command::Cleanup(action) => cleanup::run(action, &store, cli.json)?,
        Command::Stats => {
            let s = ruca_workspace::activity_stats::summary(store.profile_dir())?;
            print(
                cli.json,
                "stats",
                &s,
                [format!(
                    "Agents: {}  Reviews: {}  Agent time: {} ms",
                    s.total_agents_spawned, s.total_prs_created, s.total_agent_time_ms
                )],
            )?;
        }
        Command::Doctor { worktree } => doctor::report(&store, worktree.as_deref(), cli.json)?,
        Command::Agent(AgentCommand::Version { agent }) => doctor::agent_version(&agent, cli.json)?,
        Command::Account(action) => account::run(&store, action, cli.json)?,
        Command::Migration(action) => migration::run(&store, action, cli.json)?,
        Command::Profile(ProfileAction::GithubCheckRefresh {
            cadence,
            reuse_seconds,
        }) => {
            let policy = if cadence.is_some() || reuse_seconds.is_some() {
                store.set_github_check_policy(cadence.map(Some), reuse_seconds)?
            } else {
                store.github_check_policy()?
            };
            print(
                cli.json,
                "githubCheckRefresh",
                &policy,
                [serde_json::to_string(&policy)?],
            )?;
        }
        Command::Profile(ProfileAction::Import { file }) => {
            let data = store.import_profile(io::BufReader::new(open(&file)?))?;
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
            EnvironmentAction::Label { name, label } => {
                let label = if let Some(label) = label {
                    store.set_ssh_label(&name, &label, &store.pin_ssh_environment(&name)?)?;
                    label
                } else {
                    store
                        .ssh_targets()?
                        .remove(&name)
                        .ok_or_else(|| io::Error::other("Unknown SSH environment"))?
                        .0
                };
                print(cli.json, "label", &label, [&label])?;
            }
            EnvironmentAction::Show { name } => {
                let env = store
                    .environments()?
                    .remove(&name)
                    .ok_or_else(|| io::Error::other("Unknown environment"))?;
                print(
                    cli.json,
                    "environment",
                    &env,
                    [format!(
                        "{} via {} ({})",
                        name,
                        env.ssh.as_deref().unwrap_or("direct"),
                        env.pairing_file.display()
                    )],
                )?;
            }
            EnvironmentAction::Edit {
                name,
                rename,
                pairing_file,
                ssh,
                direct,
            } => {
                let mut entry = store
                    .environments()?
                    .remove(&name)
                    .ok_or_else(|| io::Error::other("Unknown environment"))?;
                let original = entry.clone();
                if let Some(path) = pairing_file {
                    let offer = ruca_remote::Offer::read_file(&path).map_err(io::Error::other)?;
                    if entry.host_key != offer.pinned_host_key() {
                        return Err(io::Error::other(
                            "The pairing file identifies a different host",
                        ));
                    }
                    entry.pairing_file = path;
                }
                if let Some(alias) = ssh {
                    if !ruca_remote::ssh::valid_alias(&alias) {
                        return Err(io::Error::other(
                            "Expected an OpenSSH alias, user@host, or ssh://user@host:port",
                        ));
                    }
                    entry.ssh = Some(alias);
                } else if direct {
                    entry.ssh = None;
                }
                let to = rename.as_deref().unwrap_or(&name);
                store.edit_environment(&name, &original, to, entry)?;
                print(cli.json, "updated", &to, [to])?;
            }
            EnvironmentAction::SshConfig {
                config,
                query,
                alias,
            } => {
                let home = dirs::home_dir()
                    .ok_or_else(|| io::Error::other("Could not locate the home directory"))?;
                if let Some(path) = &config
                    && !path.metadata()?.is_file()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Choose a regular SSH config file",
                    ));
                }
                let path = config.unwrap_or_else(|| home.join(".ssh").join("config"));
                let aliases = ruca_workspace::ssh_config::select(&path, &home, alias.as_deref())?;
                let targets = store.ssh_targets()?;
                let query = query.trim().to_ascii_lowercase();
                let mut results = Vec::new();
                let mut names = Vec::new();
                for host in aliases.iter().filter(|h| h.matches(&query)) {
                    let registered: Vec<_> = targets
                        .iter()
                        .filter_map(|(name, (_, address))| {
                            let (route, _, _) = ruca_remote::ssh::registered_address(address)?;
                            route.eq_ignore_ascii_case(&host.alias).then_some(name)
                        })
                        .collect();
                    let mut label = host.alias.clone();
                    if alias.is_some() {
                        for (key, value) in [
                            ("HostName", host.hostname.clone()),
                            ("User", host.user.clone()),
                            ("Port", host.port.map(|p| p.to_string())),
                        ] {
                            if let Some(v) = value {
                                label.push_str(&format!("  {key}={}", v.escape_default()));
                            }
                        }
                    }
                    names.push(label);
                    results.push(json!({"alias":host.alias,"hostname":host.hostname,"user":host.user,"port":host.port,"environments":registered}));
                }
                print(cli.json, "hosts", &results, names)?;
            }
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
                    .is_some_and(|s| !ruca_remote::ssh::valid_alias(s))
                {
                    return Err(io::Error::other(
                        "Expected an OpenSSH alias, user@host, or ssh://user@host:port",
                    ));
                }
                let host_key = ruca_remote::Offer::read_file(&pairing_file)
                    .map_err(io::Error::other)?
                    .pinned_host_key();
                store.add_environment(
                    &name,
                    ruca_workspace::Environment {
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
            EnvironmentAction::Browse {
                name,
                path,
                windows,
            } => {
                let alias = ssh_target(&store, &name)?;
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let list = rt
                    .block_on(ruca_remote::ssh::browse::browse(&alias, &path, windows))
                    .map_err(io::Error::other)?;
                print(
                    cli.json,
                    "directory",
                    &list,
                    list.entries.iter().map(|e| {
                        format!(
                            "{}{}",
                            e.name.escape_debug(),
                            if e.is_directory { "/" } else { "" }
                        )
                    }),
                )?;
            }
            EnvironmentAction::Inspect { name, query } => {
                let env = store
                    .environments()?
                    .remove(&name)
                    .ok_or_else(|| io::Error::other("Unknown environment"))?;
                let offer =
                    ruca_remote::Offer::read_file(&env.pairing_file).map_err(io::Error::other)?;
                if offer.pinned_host_key() != env.host_key {
                    return Err(io::Error::other(
                        "Saved host key does not match the access link",
                    ));
                }
                let q = match query {
                    RemoteQuery::Status => ruca_remote::Query::Status,
                    RemoteQuery::Repositories => ruca_remote::Query::Repositories,
                    RemoteQuery::Worktrees => ruca_remote::Query::Worktrees,
                    RemoteQuery::Activity => ruca_remote::Query::Activity,
                };
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let reply = rt
                    .block_on(async {
                        if let Some(alias) = env.ssh {
                            ruca_remote::ssh::inspect_via_ssh(&alias, offer, q).await
                        } else {
                            ruca_remote::inspect(offer, q).await
                        }
                    })
                    .map_err(io::Error::other)?;
                use io::Write;
                let mut out = stdout();
                serde_json::to_writer_pretty(&mut out, &reply)?;
                writeln!(out)?;
                return Ok(if reply["ok"] == true { 0 } else { 1 });
            }
        },
        Command::Review(r) => return r.run(&store, cli.json),
        Command::Git(action) => action.run(&store, cli.json)?,
        Command::Gitlab(action) => action.run(&store, cli.json)?,
        Command::Composio(options) => options.run(cli.json)?,
        Command::Google(options) => options.run(cli.json)?,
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
            pull.run(&store, &ws.path, cli.json)?;
        }
        Command::Skills(command) => command.run(&store, cli.json)?,
        Command::Plugin(Plugin::Catalog(action)) => plugin_catalog::run(&store, action, cli.json)?,
        Command::Plugin(Plugin::System { action }) => {
            let enabled = match action {
                PluginSystem::Status => store.plugin_system_enabled()?,
                PluginSystem::Enable | PluginSystem::Disable => {
                    let enabled = matches!(action, PluginSystem::Enable);
                    store.set_plugin_system_enabled(enabled)?;
                    enabled
                }
            };
            print(
                cli.json,
                "enabled",
                &enabled,
                [if enabled { "enabled" } else { "disabled" }],
            )?;
        }
        Command::Plugin(Plugin::Worker(action)) => worker::run(&store, action, cli.json)?,
        Command::Plugin(Plugin::Status { plugin, kind }) => {
            worker::status(&store, &plugin, kind, cli.json)?
        }
        Command::Plugin(Plugin::Refresh { plugin, approve }) => {
            worker::refresh(&store, &plugin, approve.as_deref(), cli.json)?
        }
        Command::Plugin(Plugin::Logs {
            plugin,
            after,
            clear,
        }) => worker::owner_logs(&store, &plugin, after.as_deref(), clear, cli.json)?,
        Command::Plugin(Plugin::Inspect { target, kind }) => {
            worker::manage(&store, &target, kind, None, None, cli.json)?;
        }
        Command::Plugin(Plugin::Enable {
            plugin,
            kind,
            approve,
        }) => {
            worker::manage(
                &store,
                &plugin,
                kind,
                Some(true),
                approve.as_deref(),
                cli.json,
            )?;
        }
        Command::Plugin(Plugin::Disable { plugin, kind }) => {
            worker::manage(&store, &plugin, kind, Some(false), None, cli.json)?;
        }
        Command::Plugin(Plugin::Install { path }) => {
            let key = store.install_theme_pack(&path)?;
            print(cli.json, "plugin", &key, [&key])?;
        }
        Command::Plugin(Plugin::Remove { plugin }) => {
            store.remove_theme_pack(&plugin)?;
            print(cli.json, "removed", &plugin, [&plugin])?;
        }
        Command::Plugin(Plugin::List) => {
            let packs = store.installed_theme_packs()?;
            print(cli.json, "plugins", &packs, packs.keys())?;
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
                eprintln!("ruca: showing the first 256 KiB");
            }
            print(
                cli.json,
                "changes",
                &changes,
                [changes.text.trim_end_matches('\n')],
            )?;
        }
        Command::Agent(AgentCommand::Preferences {
            default,
            enable,
            disable,
        }) => {
            let prefs = if default.is_none() && enable.is_empty() && disable.is_empty() {
                store.agent_preferences()?
            } else {
                store.update_agent_preferences(
                    default.as_deref(),
                    &enable,
                    &disable,
                    agents::supported,
                )?
            };
            print(
                cli.json,
                "settings",
                &prefs,
                [
                    format!(
                        "Default: {}",
                        prefs.default_tui_agent.as_deref().unwrap_or("auto")
                    ),
                    format!(
                        "Disabled: {}",
                        prefs
                            .disabled_tui_agents
                            .iter()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ],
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
            let installed = agents::installed();
            let chosen = if let Some(agent) = agent {
                Some(installed.iter().find(|a| a.id == agent).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("Agent '{agent}' unavailable. See 'ruca agent installed'."),
                    )
                })?)
            } else {
                let prefs = store.agent_preferences()?;
                agents::pick(
                    &installed,
                    prefs.default_tui_agent.as_deref(),
                    &prefs.disabled_tui_agents,
                )
            };
            return match chosen {
                Some(agent) => launch(&worktree, &agent.argv(prompt.as_deref())?),
                None if prompt
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty()) =>
                {
                    Err(io::Error::other(
                        "Select an installed agent to receive a prompt",
                    ))
                }
                None => launch(&worktree, &[]),
            };
        }
        Command::Exec { worktree, argv } => return launch(&worktree, &argv),
        Command::Project {
            action: ProjectAction::Group(action),
        } => groups::run(&store, action, cli.json)?,
        Command::Repo(Repo::Visibility { repo, hide, show }) => {
            let (p, hidden) = store.project_hidden(&repo, (hide || show).then_some(hide))?;
            let state = if hidden.is_some() {
                "hidden"
            } else {
                "visible"
            };
            print(
                cli.json,
                "visibility",
                &serde_json::json!({"repo":p,"hidden":hidden.is_some(),"hiddenAt":hidden}),
                [state],
            )?;
        }
        Command::Repo(Repo::List { visible_only: true }) => {
            let (mut projects, hidden) = store.project_visibility()?;
            projects.retain(|p| !hidden.contains_key(&p.path));
            print(
                cli.json,
                "repos",
                &projects,
                projects.iter().map(|p| p.path.display()),
            )?;
        }
        Command::Repo(Repo::List {
            visible_only: false,
        })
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
            let input = open(&file)?;
            let report = store.import_repos(io::BufReader::new(input))?;
            let summary = format!(
                "Added {}, already registered {}, remote entries skipped {}",
                report.added, report.existing, report.remote
            );
            print(cli.json, "import", &report, [summary])?;
        }
        Command::Repo(Repo::Settings(settings)) => settings.run(&store, cli.json)?,
        Command::Repo(Repo::Reorder { paths }) => {
            let rows = store.reorder_projects(&paths)?;
            print(
                cli.json,
                "repos",
                &rows,
                rows.iter().map(|p| p.path.display()),
            )?;
        }
        Command::Repo(Repo::DefaultCreateParent { set, reset }) => {
            if set.is_some() || reset {
                store.set_default_create_parent(set)?;
            }
            let path = store.default_create_parent()?;
            print(cli.json, "parentPath", &path, [path.display()])?;
        }
        Command::Repo(Repo::CheckCloneTarget {
            url,
            destination,
            folder_name,
        }) => {
            use ruca_workspace::CloneTargetCheck;
            let check = store.check_clone_target(&url, &destination, folder_name.as_deref())?;
            let display = match &check {
                CloneTargetCheck::Free { folder_name } => format!("{folder_name} is available"),
                CloneTargetCheck::Taken {
                    folder_name,
                    suggested_folder_name,
                    ..
                } => match suggested_folder_name {
                    Some(name) => format!("{folder_name} is occupied. Suggested folder: {name}"),
                    None => format!("{folder_name} is occupied"),
                },
            };
            print(cli.json, "target", &check, [display])?;
        }
        Command::Repo(Repo::CheckTarget { path }) => {
            let path = store.new_project_target(&path)?;
            print(cli.json, "available", &path, [path.display()])?;
        }
        Command::Repo(action) => {
            if matches!(action, Repo::Create { .. } | Repo::Clone { .. }) {
                ruca_workspace::interrupt::watch();
            }
            let project = match action {
                Repo::Add { path, kind } => store.add_as(&path, kind.into())?,
                Repo::Create { path, name, kind } => match (path, name) {
                    (Some(path), None) => store.provision(&path, kind.into(), None)?,
                    (None, Some(name)) => store.create_named_project(&name, kind.into())?,
                    _ => unreachable!("clap requires one destination"),
                },
                Repo::Clone {
                    url,
                    path,
                    destination,
                    folder_name,
                } => match (path, destination) {
                    (Some(path), None) => store.provision(&path, ProjectKind::Git, Some(&url))?,
                    (None, Some(parent)) => {
                        store.clone_under(&url, &parent, folder_name.as_deref())?
                    }
                    _ => unreachable!("clap requires one destination"),
                },
                Repo::Rename { repo, name } => store.rename_project(&repo, &name)?,
                Repo::DefaultCreateParent { .. }
                | Repo::CheckCloneTarget { .. }
                | Repo::CheckTarget { .. }
                | Repo::Settings(_)
                | Repo::Reorder { .. } => {
                    unreachable!()
                }
                Repo::Show { repo } => repo_at(&store, &repo)?,
                Repo::Remove { repo } => store.remove(&repo)?,
                Repo::List { .. } | Repo::Visibility { .. } | Repo::Import { .. } => unreachable!(),
            };
            print(cli.json, "repo", &project, [project.path.display()])?;
        }
        Command::Worktree(Worktree::Reorder { worktree }) => {
            if worktree.len() > ruca_workspace::worktree_order::MAX_ROWS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Choose at most 256 worktrees",
                ));
            }
            let mut seen = BTreeSet::new();
            let targets = worktree
                .iter()
                .map(|path| {
                    let (project, row) = resolve_workspace(&store, path)?;
                    if !seen.insert(row.path.clone()) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!(
                                "{} is given more than once. Name each worktree once.",
                                row.path.display()
                            ),
                        ));
                    }
                    ruca_workspace::worktree_order::Target::capture(&store, &project, &row.path)
                })
                .collect::<io::Result<Vec<_>>>()?;
            let updated = store.persist_worktree_order(&targets.iter().collect::<Vec<_>>())?;
            print(cli.json, "updated", &updated, [updated.to_string()])?;
        }
        Command::Worktree(Worktree::Metadata {
            worktree,
            name,
            comment,
            status,
            pinned,
            unread,
            order,
        }) => {
            let (p, w) = resolve_workspace(&store, &worktree)?;
            let patch = ruca_workspace::workspace_meta::Patch {
                name,
                comment,
                status,
                pinned,
                unread,
                order,
            };
            let data = store.workspace_metadata(&p, &w, patch)?;
            print(
                cli.json,
                "metadata",
                &data,
                [serde_json::to_string_pretty(&data)?],
            )?;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::Worktree(Worktree::RemovalRecovery {
            instance,
            restore_interrupted,
        }) => {
            let recovery = ruca_workspace::lineage::recovery::Recovery::read(&store, instance)?;
            if restore_interrupted {
                recovery.restore_interrupted(&store)?;
            }
            let status = recovery.describe(&store)?;
            print(
                cli.json,
                "recovery",
                &status,
                [serde_json::to_string_pretty(&status)?],
            )?;
        }
        Command::Worktree(Worktree::PublishCallerIdentity { worktree }) => {
            let (p, w) = resolve_workspace(&store, &worktree)?;
            let checkout = ruca_workspace::lineage::Checkout::read(&p.path, &w.path)?;
            let parent = store.publish_caller_parent(&p, &w.path, &checkout)?;
            print(
                cli.json,
                "callerParent",
                &parent,
                [serde_json::to_string_pretty(&parent)?],
            )?;
        }
        Command::Worktree(Worktree::ResolveCallerParent { repo, mut context }) => {
            let p = store.get(&repo)?;
            let caller = worktree_caller::OwnerCaller::read(&store, &p, &mut context)?;
            let result = context.resolve(&store, &caller.rows, caller.terminal)?;
            print(
                cli.json,
                "callerParent",
                &result,
                [serde_json::to_string_pretty(&result)?],
            )?;
        }
        Command::Worktree(Worktree::LineageList { repo }) => {
            let p = store.get(&repo)?;
            let visible = store
                .workspaces(&p, false)?
                .into_iter()
                .map(|w| w.path)
                .collect();
            let result =
                store.lineage_list(&std::collections::BTreeMap::from([(p.path, visible)]))?;
            print(
                cli.json,
                "worktreeLineage",
                &result,
                [serde_json::to_string_pretty(&result)?],
            )?;
        }
        Command::Worktree(Worktree::Lineage { repo }) => {
            let rows = store.lineage(&store.get(&repo)?)?;
            print(
                cli.json,
                "lineage",
                &rows,
                rows.iter()
                    .map(|(c, p)| format!("{} <- {}", c.display(), p.display())),
            )?;
        }
        Command::Worktree(Worktree::SetParent {
            worktree, parent, ..
        }) => {
            let (p, w) = resolve_workspace(&store, &worktree)?;
            let par = parent
                .map(|path| resolve_workspace(&store, &path).map(|(_, w)| w.path))
                .transpose()?;
            store.set_parent(&p, &w.path, par.as_deref())?;
            print(cli.json, "worktree", &w, [w.path.display()])?;
        }
        Command::Worktree(Worktree::PreviewRemoval { worktree, nested }) => {
            let (p, w) = resolve_workspace(&store, &worktree)?;
            let plan = if nested {
                json!(store.preview_nested_removal(&p, &w.path)?)
            } else {
                json!(store.preview_removal(&p, &w.path)?)
            };
            print(
                cli.json,
                "removal",
                &plan,
                [serde_json::to_string_pretty(&plan)?],
            )?;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::Worktree(Worktree::ArchiveCheckout {
            repo,
            worktree,
            expect_head,
        }) => {
            let p = store.get(&repo)?;
            let abs = std::path::absolute(&worktree)?;
            let path = ruca_workspace::canonical_path(
                abs.parent()
                    .ok_or_else(|| io::Error::other("Expected a managed checkout parent"))?,
            )?
            .join(
                abs.file_name()
                    .ok_or_else(|| io::Error::other("Expected a checkout name"))?,
            );
            let session_store = ruca_sessions::Store::at(store.profile_dir())?;
            let w = session_store.with_starts_paused(|| {
                if ruca_sessions::activity::checkout_busy(store.profile_dir(), &path)? {
                    return Err(io::Error::other(
                        "Checkout has an active or unresolved terminal",
                    ));
                }
                store.archive_checkout(&p, &path, &expect_head)
            })?;
            let result = json!({"worktreeId": format!("{}::{}",p.runtime_id(),w.path.display()),"path":w.path,"branch":w.branch});
            print(cli.json, "archive", &result, [w.path.display()])?;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::Worktree(Worktree::ArchiveStatus { repo, worktree }) => {
            let status = store.checkout_archive_status(&store.get(&repo)?, &worktree)?;
            print(
                cli.json,
                "archive",
                &status,
                [serde_json::to_string_pretty(&status)?],
            )?;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Command::Worktree(Worktree::RestoreCheckout { repo, worktree }) => {
            let p = store.get(&repo)?;
            let w = store.restore_checkout(&p, &worktree)?;
            print(cli.json, "worktree", &w, [w.path.display()])?;
        }
        Command::Worktree(Worktree::Remove {
            worktree,
            expect_head,
        }) => {
            let (p, w) = resolve_workspace(&store, &worktree)?;
            // Nobody was asked about commits that only its own log has.
            let plan = store.remove_linked_worktree(&p, &w.path, &expect_head, 0)?;
            stop_sessions(&store, &w.path).map_err(|e| {
                io::Error::other(format!(
                    "Removed {}, but its terminals and agents may still run: {e}",
                    w.path.display()
                ))
            })?;
            // It takes the user's agreement to the script as it is, which only the app asks for.
            if !cli.json
                && store
                    .archive_script(&p)
                    .is_ok_and(|script| script.is_some())
            {
                eprintln!(
                    "warning: the project's archive script did not run. The desktop app shows it and runs it on request before it deletes a workspace."
                );
            }
            print(cli.json, "removed", &plan.workspace, [w.path.display()])?;
        }
        Command::Worktree(Worktree::Activate { worktree }) => {
            let (p, w) = resolve_workspace(&store, &worktree)?;
            store.select_workspace(&p, &w)?;
            print(cli.json, "worktree", &w, [w.path.display()])?;
        }
        Command::Worktree(Worktree::PrepareBase {
            repo,
            base,
            remote,
            refresh,
        }) => {
            ruca_workspace::interrupt::watch();
            if refresh {
                let (reference, commit, status) = refreshed_base(&store, &repo, base.as_deref())?;
                let result =
                    serde_json::json!({"reference":reference,"commit":commit,"refresh":status});
                print(
                    cli.json,
                    "base",
                    &result,
                    [format!("{reference} {commit} ({status})")],
                )?;
            } else {
                let (reference, commit) =
                    store.prepare_worktree_base(&repo, base.as_deref(), remote.as_deref())?;
                let result = serde_json::json!({"reference":reference,"commit":commit});
                print(cli.json, "base", &result, [format!("{reference} {commit}")])?;
            }
        }
        Command::Worktree(Worktree::Ps { worktree }) => {
            let (_, w) = resolve_workspace(&store, &worktree)?;
            ports::processes(&w.path, cli.json)?;
        }
        Command::Worktree(Worktree::List { repo, archived }) => {
            let rows = match repo {
                Some(path) => listed(&store, &repo_at(&store, &path)?, archived)?,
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
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                Worktree::ArchiveCheckout { .. }
                | Worktree::ArchiveStatus { .. }
                | Worktree::RestoreCheckout { .. } => {
                    unreachable!()
                }
                Worktree::RetiredNames { repo } => {
                    let project = repo_at(&store, &repo)?;
                    let remembered =
                        ruca_sessions::activity::remembered_worktree_names(&store, &project)?;
                    let result = store.retired_names(&project, &remembered)?;
                    print(
                        cli.json,
                        "retiredNames",
                        &result,
                        [serde_json::to_string_pretty(&result)?],
                    )?;
                    return Ok(0);
                }
                Worktree::Current => resolve_workspace(&store, Path::new("active"))?.1,
                Worktree::Show { worktree } => resolve_workspace(&store, &worktree)?.1,
                Worktree::Create {
                    repo,
                    name,
                    path,
                    base,
                    refresh_base,
                    sparse_preset,
                    parent_worktree,
                    no_parent,
                    mut context,
                } => {
                    ruca_workspace::interrupt::watch();
                    let project = match repo {
                        Some(path) => repo_at(&store, &path)?,
                        None => resolve_workspace(&store, Path::new("active"))?.0,
                    };
                    let parent = if no_parent {
                        None
                    } else {
                        worktree_caller::prepare(
                            &store,
                            &project,
                            &mut context,
                            parent_worktree.as_deref(),
                        )?
                    };
                    let base = if refresh_base {
                        Some(refreshed_base(&store, &project.path, base.as_deref())?.1)
                    } else {
                        base
                    };
                    let worktree = if let Some(name) = name {
                        store.create_worktree_parented(
                            &project,
                            &name,
                            path.as_deref(),
                            base.as_deref(),
                            sparse_preset.as_deref(),
                            parent.as_ref(),
                        )?
                    } else {
                        let remembered =
                            ruca_sessions::activity::remembered_worktree_names(&store, &project)?;
                        store.create_automatic_parented(
                            &project,
                            base.as_deref(),
                            sparse_preset.as_deref(),
                            &remembered,
                            parent.as_ref(),
                        )?
                    };
                    use ruca_workspace::lineage::{Checkout, CreationSource};
                    if let Err(error) =
                        Checkout::read(&project.path, &worktree.path).and_then(|pin| {
                            store.record_new_branch_creation(
                                &project,
                                &worktree,
                                &pin,
                                CreationSource::Cli,
                            )
                        })
                    {
                        eprintln!("ruca: worktree created, but its source was not saved: {error}");
                    }
                    if let Err(e) = worker::workspace_created(&store, &project, &worktree) {
                        eprintln!("ruca: worktree created, plugin event delivery failed: {e}");
                    }
                    worktree
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                Worktree::RemovalRecovery { .. } => unreachable!(),
                Worktree::Reorder { .. }
                | Worktree::Metadata { .. }
                | Worktree::PrepareBase { .. }
                | Worktree::Ps { .. }
                | Worktree::PublishCallerIdentity { .. }
                | Worktree::ResolveCallerParent { .. }
                | Worktree::LineageList { .. }
                | Worktree::Lineage { .. }
                | Worktree::SetParent { .. }
                | Worktree::Remove { .. }
                | Worktree::PreviewRemoval { .. }
                | Worktree::Activate { .. }
                | Worktree::List { .. }
                | Worktree::Archive { .. }
                | Worktree::Restore { .. } => {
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
        if error.get_ref().is_some_and(|e| e.is::<ReaderGone>()) {
            // What a shell reports for a tool that SIGPIPE ended.
            return 141;
        }
        if json {
            eprintln!(
                "{}",
                json!({"ok": false, "error": {"message": error.to_string()}})
            );
        } else {
            eprintln!("ruca: {error}");
        }
        let time_up = error.get_ref().is_some_and(|e| e.is::<desktop::TimeUp>());
        // What `timeout` exits with.
        if time_up { 124 } else { 1 }
    });
    std::process::exit(code);
}
