mod artifact_cli;
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ruca_remote::{
    FileOperation, FileTransfer, Offer, Query, RuntimeRequest, TerminalControl, inspect,
};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
};

/// The `stop` that `--inspect` returned.
#[derive(clap::Args)]
struct RebaseStop {
    #[arg(long)]
    head: String,
    #[arg(long)]
    step: String,
    #[arg(long)]
    incarnation: String,
}
#[derive(clap::Args)]
struct CommitActionArgs {
    #[arg(long)]
    worktree: String,
    /// Full selected single-parent commit ID.
    #[arg(long)]
    commit_id: String,
    /// Apply only the candidate matching this preview UUID. Omit for a preview.
    #[arg(long)]
    approval: Option<uuid::Uuid>,
}
impl CommitActionArgs {
    fn request(self, revert: bool) -> RuntimeRequest {
        RuntimeRequest::GitCommitAction {
            worktree: self.worktree,
            commit_id: self.commit_id,
            approval: self.approval,
            revert,
        }
    }
}

#[derive(clap::Args)]
struct AdvanceArgs {
    #[arg(long)]
    worktree: String,
    #[arg(long)]
    branch: String,
    /// Full current local commit ID.
    #[arg(long)]
    expected_head: String,
    /// Full reviewed origin commit ID.
    #[arg(long)]
    target_head: String,
}
impl AdvanceArgs {
    fn request(self, fetch: bool) -> RuntimeRequest {
        RuntimeRequest::GitAdvance {
            worktree: self.worktree,
            branch: self.branch,
            expected_head: self.expected_head,
            target_head: self.target_head,
            fetch,
        }
    }
}

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about = "Inspect a directly paired ruca runtime")]
struct Cli {
    #[command(subcommand)]
    query: Action,
    /// File containing the runtime pairing link or bare code. Use - to read stdin.
    #[arg(long, global = true, default_value = "-")]
    pairing_file: PathBuf,
    /// Use the saved pairing, pinned host key and SSH route for this environment.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[arg(long,global=true,conflicts_with_all=["pairing_file","relay_mobile","ssh","wsl"])]
    environment: Option<String>,
    /// Inspect a mobile-scoped relay invite through its assigned cell.
    #[arg(long, global = true)]
    relay_mobile: bool,
    /// Inspect a loopback runtime on an existing OpenSSH host.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[arg(long, global = true, conflicts_with = "relay_mobile")]
    ssh: Option<String>,
    /// Inspect a loopback runtime in a registered local WSL distribution from Windows.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[arg(long, global = true, conflicts_with_all = ["ssh","relay_mobile"])]
    wsl: Option<String>,
}
#[derive(clap::Args)]
struct DirectoryTransfer {
    #[arg(long)]
    worktree: String,
    #[arg(long)]
    from: String,
    #[arg(long)]
    to: String,
}

#[derive(clap::Args)]
struct TransferFile {
    #[arg(long)]
    worktree: String,
    #[arg(long)]
    from: String,
    #[arg(long)]
    to: String,
    /// Optional diskSignature from read-file or sha256:<hex> for binary content.
    #[arg(long)]
    expected_signature: Option<String>,
}

impl TransferFile {
    fn request(self, kind: FileTransfer) -> RuntimeRequest {
        RuntimeRequest::File {
            worktree: self.worktree,
            relative_path: self.from,
            operation: FileOperation::Transfer {
                kind,
                destination: self.to,
                expected_signature: self.expected_signature,
            },
        }
    }
}

#[derive(clap::Args)]
struct DocPreview {
    #[arg(long)]
    worktree: String,
    /// Relative path of the document entry.
    #[arg(long)]
    entry: String,
    /// Relative path of the requested entry or asset.
    #[arg(long)]
    path: String,
    /// Document asset root below the worktree.
    #[arg(long)]
    implicit_root: Option<String>,
    /// Additional authorized file or directory. Repeat for multiple roots.
    #[arg(long = "authorized-root")]
    authorized_roots: Vec<String>,
}

impl DocPreview {
    fn request(self, range: Option<(u64, u32, bool)>) -> RuntimeRequest {
        RuntimeRequest::File {
            worktree: self.worktree,
            relative_path: self.path,
            operation: FileOperation::DocPreview {
                entry: self.entry,
                implicit_root: self.implicit_root,
                authorized_roots: self.authorized_roots,
                range,
            },
        }
    }
}

#[derive(clap::Args)]
struct GithubRepository {
    #[arg(long)]
    owner: String,
    #[arg(long)]
    repo: String,
    #[arg(long)]
    host: Option<String>,
}
#[derive(Subcommand)]
enum Action {
    /// Prepare a team, install its private tmux shim or run a scoped pane operation.
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    #[command(subcommand)]
    AgentTeams(ruca_remote::agent_teams::Action),
    /// Read shared Linear organizations and the active viewer display name.
    LinearStatus,
    /// Select the active Linear organization or all explicitly approved accounts.
    LinearSelectWorkspace {
        workspace: String,
    },
    /// Check the existing credentials for a shared Linear organization.
    LinearTestConnection {
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Read Linear views and their contents from shared organizations.
    #[command(subcommand)]
    LinearViews(ruca_remote::linear_views::Views),
    /// Read issue context or submit an approved Linear change for one organization.
    LinearChange(ruca_remote::linear_change::Request),
    /// Search or read issues in explicitly shared Linear organizations.
    #[command(subcommand)]
    LinearIssues(ruca_remote::linear_views::Issues),
    /// Browse a shared Linear project catalog.
    #[command(subcommand)]
    LinearProjects(ruca_remote::linear_views::Projects),
    /// Read a shared Linear team directory.
    LinearTeams {
        /// Resolve team IDs or keys and return compact agent-facing results.
        #[arg(long, global = true)]
        agent: bool,
        #[arg(long, global = true)]
        workspace: Option<String>,
        #[command(subcommand)]
        action: ruca_remote::linear_views::Teams,
    },

    /// Manage host-approved agent CLI installations.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    AgentCliUpdate {
        #[command(subcommand)]
        action: ruca_remote::agent_updates::Action,
    },
    /// List project groups shared by the paired host.
    ProjectGroups,
    /// Move a selected registered project into an editable group or back to the root.
    ProjectGroupMove {
        repo: String,
        #[arg(long, required_unless_present = "ungroup", conflicts_with = "ungroup")]
        group_id: Option<String>,
        #[arg(long)]
        ungroup: bool,
        #[arg(long, allow_hyphen_values = true)]
        order: Option<f64>,
    },
    /// Create a child group in a managed group tree.
    ProjectGroupCreate {
        name: String,
        #[arg(long)]
        parent_group_id: String,
        #[arg(long)]
        parent_path: Option<String>,
        #[arg(long,value_parser=["manual","folder-scan","migration"])]
        created_from: Option<String>,
    },
    /// Ungroup repositories and remove the managed group and its child groups.
    ProjectGroupDelete {
        id: String,
    },
    /// Scan one absolute project root on the paired destination.
    ProjectGroupScanNested {
        #[arg(long)]
        path: String,
    },
    /// Register selected absolute paths from the destination's current nested checkout scan.
    ProjectGroupImportNested {
        #[arg(long)]
        parent_path: String,
        #[arg(long, default_value = "")]
        group_name: String,
        #[arg(long = "project-path", required = true)]
        project_paths: Vec<String>,
        #[arg(long,value_parser=["group","separate"])]
        mode: String,
    },
    /// Inspect the effective setup configuration of a shared project group.
    ProjectGroupHooks {
        id: String,
        #[arg(long)]
        background: bool,
    },
    /// Apply a JSON object of group settings to a group authorized for edits.
    ProjectGroupUpdate {
        id: String,
        #[arg(long, value_name = "JSON")]
        updates: String,
    },
    /// Atomically apply a JSON array of {groupId,updates} objects to authorized groups.
    ProjectGroupUpdateMany {
        #[arg(long, value_name = "JSON")]
        mutations: String,
    },
    /// Inspect cleanup evidence for the registered checkouts shared by this host.
    CleanupScan(ruca_remote::cleanup::Scan),
    /// Recheck current evidence before returning a recent full scan.
    /// Verification can cost as much as a new scan.
    CleanupCached,
    /// Report total bytes in the shared chat database and WAL, including
    /// bot, run and imported history. This does not estimate reclaimable space.
    CleanupChatHistoryUsage,
    /// Count unregistered, protected and unverified personal chats on an approved host.
    CleanupOldChats,
    /// Review host activity that could be interrupted by a restart.
    RestartImpact,
    /// Inspect redacted MCP server configuration in an approved scope.
    McpServers {
        #[command(subcommand)]
        command: ruca_remote::mcp_servers::Cli,
    },
    /// Inspect approved Git members of a registered folder workspace.
    TaskFolderStatus(ruca_remote::task_folder::Status),
    /// Preview one approved changed file in an attached Git checkout.
    TaskFolderMemberDiff(ruca_remote::task_folder::MemberDiff),
    /// Stream read-only cleanup candidates as JSON lines.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    CleanupScanStream {
        #[command(flatten)]
        scan: ruca_remote::cleanup::Scan,
        #[arg(long)]
        scan_id: Option<String>,
    },
    /// Evaluate read-only cleanup rules across the selected host grants.
    CleanupPreview(ruca_remote::cleanup::Preview),
    /// Apply the host's saved inactive archive policy to approved checkouts, retaining all files.
    CleanupRun {
        #[arg(long)]
        request_id: uuid::Uuid,
        #[arg(long = "unsaved-worktree", allow_hyphen_values = true)]
        unsaved: Vec<String>,
    },
    /// Read this host process's latest completed cleanup report.
    CleanupReport,
    /// Read aggregate bytes and rollout count. Ctrl-C releases this consumer on its connection.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    CodexHistoryUsage {
        #[arg(long)]
        consumer_id: Option<String>,
    },
    /// Read page title and icon metadata from an owner-approved local development service.
    ProbePortPage {
        #[arg(long)]
        host: String,
        #[arg(long,value_parser=clap::value_parser!(u16).range(1..))]
        port: u16,
        #[arg(long,value_parser=["http","https"])]
        protocol: String,
    },
    /// List owned TCP listeners in explicitly shared worktrees, optionally filtering by repository ID.
    WorkspacePorts {
        #[arg(long, allow_hyphen_values = true)]
        repo: Option<String>,
    },
    /// Stop an approved running listener, optionally confirming the observed repository ID.
    WorkspacePortStop {
        pid: u32,
        #[arg(value_parser=clap::value_parser!(u16).range(1..))]
        port: u16,
        #[arg(long, allow_hyphen_values = true)]
        repo: Option<String>,
    },
    /// Stop the approved listener on the execution host returned by workspace-host-ports.
    WorkspaceHostPortStop {
        #[arg(allow_hyphen_values = true)]
        worktree: String,
        execution_host_id: String,
        pid: u32,
        #[arg(value_parser=clap::value_parser!(u16).range(1..))]
        port: u16,
    },
    /// List owned TCP listeners for the execution host of this shared worktree.
    WorkspaceHostPorts {
        #[arg(long, allow_hyphen_values = true)]
        worktree: String,
    },
    /// Follow changed file names in an owner-selected directory. Ctrl-C unsubscribes.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FileWatch {
        #[arg(long)]
        worktree: String,
        /// Unsubscribe after this many changed batches.
        #[arg(long, value_parser=clap::value_parser!(u16).range(1..))]
        batches: Option<u16>,
    },
    /// Show the approved Jira account's connection status or verify it with Jira.
    JiraConnection {
        #[command(subcommand)]
        command: ruca_remote::JiraConnection,
    },
    /// Inspect create metadata and board columns for an approved Jira project.
    JiraProject {
        #[arg(long)]
        site: String,
        #[arg(long)]
        project: String,
        #[command(subcommand)]
        command: ruca_remote::JiraProjectRead,
    },
    /// Browse the approved Jira site.
    JiraSite {
        #[arg(long)]
        site: String,
        #[command(subcommand)]
        command: ruca_remote::JiraSiteRead,
    },
    /// Create one Jira issue in an approved project and issue type.
    JiraCreateIssue {
        #[arg(long)]
        site: String,
        #[arg(long)]
        project_id: String,
        #[arg(long)]
        issue_type_id: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, default_value="{}", value_parser=|s: &str| serde_json::from_str::<serde_json::Value>(s))]
        custom_fields: serde_json::Value,
        #[arg(long)]
        user_field: Vec<String>,
    },
    /// Apply the approved field, assignee and status changes to one Jira issue.
    JiraUpdateIssue {
        #[arg(long)]
        site: String,
        #[arg(long)]
        key: String,
        #[arg(long, value_parser=|s: &str| serde_json::from_str::<serde_json::Value>(s))]
        updates: serde_json::Value,
    },
    /// Post one comment to an explicitly approved Jira issue.
    JiraAddComment {
        #[arg(long)]
        site: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        body: String,
    },
    /// List, search and read approved Jira issues and comment pages.
    JiraTasks(ruca_remote::jira_tasks::Request),
    /// Read the approved issue's summary, or available transitions and their required fields.
    JiraIssue {
        #[arg(value_enum)]
        resource: ruca_remote::JiraIssueRead,
        #[arg(long)]
        site: String,
        #[arg(long)]
        key: String,
    },
    /// Stream one approved Jira issue or comment page as chunk/end JSON lines.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    JiraStream {
        #[arg(value_parser=["issue","comments"])]
        resource: String,
        #[arg(long)]
        site: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        start: Option<u32>,
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..=100))]
        limit: Option<u32>,
    },
    /// Inspect published snapshots in an explicitly shared worktree.
    Artifact(artifact_cli::Options),
    /// List the current Windows account's registered WSL distributions.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    WslList,
    /// Verify the SSH host key and noninteractive login without requiring a remote ruca installation.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    SshTest,
    /// Attach to an independently running Linux host. Omit ADDRESS to refresh a saved login.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    SshAttach {
        name: String,
        address: Option<String>,
        #[arg(long)]
        pairing_out: PathBuf,
    },
    /// Install a signed Linux backend for the saved OpenSSH login.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    SshPrepare {
        #[arg(long)]
        feed: PathBuf,
        #[arg(long)]
        public_key: PathBuf,
        /// Advance the installed runtime from its original publisher.
        #[arg(long)]
        update: bool,
        /// Register the fresh link as this environment's credential for subsequent connections.
        #[arg(long, requires = "start")]
        activate: bool,
        /// Run the enrolled loopback host in the foreground until this SSH session ends.
        #[arg(long, requires = "pairing_out")]
        start: bool,
        /// Save the fresh access link to a new file inside a private local directory.
        #[arg(long, requires = "start")]
        pairing_out: Option<PathBuf>,
    },
    /// Enroll an SSH login on first use, install a signed GNU/Linux runtime, and start its loopback host.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    SshEnroll {
        name: String,
        address: String,
        #[arg(long)]
        listen_port: std::num::NonZeroU16,
        #[arg(long)]
        feed: PathBuf,
        #[arg(long)]
        public_key: PathBuf,
        /// Save the enrolled desktop credential to a new private file.
        #[arg(long)]
        pairing_out: PathBuf,
    },
    /// Prepare the selected registered WSL distribution from an owner-trusted local signed Linux package.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    WslPrepare {
        #[arg(long)]
        distro: String,
        #[arg(long)]
        feed: PathBuf,
        #[arg(long)]
        public_key: PathBuf,
        /// Advance the installed runtime to a newer release from its original publisher.
        #[arg(long)]
        update: bool,
    },
    /// Internal guest-side stdio bridge for the Windows WSL client.
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    #[command(hide = true)]
    WslStdio {
        target: String,
    },
    Status,
    Repositories,
    Worktrees,
    /// Store or review global or project templates without executing them.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Quick {
        #[arg(long, allow_hyphen_values = true)]
        repo: Option<String>,
        #[command(subcommand)]
        command: ruca_sessions::chat::quick::Action,
    },
    /// Read or edit the profile's default and disabled agent choices.
    AgentSettings {
        #[command(subcommand)]
        change: Option<ruca_remote::settings::Change>,
    },
    /// Show aggregate native-chat token measurements in one approved worktree.
    Usage(ruca_remote::usage::Query),
    /// Inspect disk usage on a worktree shared for read-only analysis.
    WorkspaceSpace {
        #[command(subcommand)]
        command: ruca_remote::workspace_space::Cli,
    },
    /// Read explicitly shared worktree PTY counts and structured provider activity.
    WorktreePs {
        #[arg(long)]
        limit: Option<u64>,
        #[arg(long)]
        snapshot: bool,
        #[arg(long)]
        after_snapshot_id: Option<String>,
        #[arg(long)]
        accept_row_delta: bool,
        #[arg(long)]
        include_agent_wait: bool,
    },
    Activity,
    /// Read explicitly shared plain folder records.
    FolderWorkspaces,
    /// Read one saved plain-folder record by the ID from folder-workspaces.
    FolderShow {
        folder_workspace_id: String,
    },
    /// Check the saved path for a shared folder.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderPathStatus(ruca_remote::FolderPathArgs),
    /// Update the saved metadata of a folder explicitly shared for editing.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderUpdate(ruca_remote::FolderUpdateArgs),
    /// Forget a folder registration approved for removal by its host owner.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderDelete(ruca_remote::FolderDeleteArgs),
    /// Register an existing plain folder in an approved project group.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderCreate(ruca_remote::FolderCreateArgs),
    Projects,
    ProjectSetups,
    /// Check a bot's selected Composio tools and approved discovery metadata.
    BotTools(ruca_remote::bot_tools::Request),
    /// Manage approved bot profiles, creation slots and group rosters.
    #[command(subcommand)]
    BotAdmin(ruca_remote::bot_admin::Command),
    /// Check or select an operator-approved signed backend on the host.
    #[command(subcommand)]
    ManagedRuntime(ruca_remote::managed::Command),
    /// Use approved Workspace resources on the host's Google account.
    #[command(subcommand)]
    Google(ruca_remote::google::Command),
    /// Inspect or invoke explicitly approved installed plugin snapshots.
    #[command(subcommand)]
    Plugin(ruca_remote::plugins::Command),
    /// List, transfer and verify managed agent skills on an approved worktree.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Skills(ruca_remote::skills::Request),
    /// List, inspect, launch or recover approved provider sessions.
    Agent {
        #[command(subcommand)]
        command: ruca_remote::agents::Command,
    },
    /// Select a provider account for an approved new chat, or manage permitted labels.
    #[command(subcommand)]
    Account(ruca_remote::agent_accounts::Command),
    /// List individually shared native chat titles and state without message previews.
    ChatList,
    /// List interrupted controlled chat turns available when the host started.
    ChatRecovery,
    /// List approved chat slots, or open the one conversation assigned to a slot.
    ChatCreate {
        slot: Option<uuid::Uuid>,
    },
    /// Inspect or control an explicitly shared provider conversation.
    Chat(ruca_remote::agent_chat::Request),
    /// Plan and inspect runs, workers and approval gates in a shared workspace.
    Run(ruca_remote::orchestration::Request),
    /// Exchange questions and answers with a specific local run.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    RunMail(ruca_remote::run_mail::Request),
    /// Read or update native chat activity for one approved workspace.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    AgentActivity(ruca_remote::agent_activity::Request),
    /// Review and manage selected time schedules for local bots.
    Schedule {
        #[command(subcommand)]
        command: ruca_remote::schedules::Command,
    },
    /// Inspect and manage explicitly shared bot boards, memories and discussions.
    Bot {
        #[command(subcommand)]
        command: ruca_remote::bots::Command,
    },
    /// Inspect a shared local webhook or change its explicitly authorized pause state.
    Webhook {
        #[command(subcommand)]
        command: ruca_remote::WebhookCommand,
    },
    /// Read verified links between Git checkouts explicitly shared for lineage.
    WorktreeLineageList,
    /// Edit the explicitly shared Git checkout label, note, pinned and unread flags.
    WorktreeSet(ruca_remote::WorktreeSet),
    /// Save the approved local Git worktree IDs in first-to-last order.
    WorktreeOrder {
        #[arg(long = "id", required = true)]
        ids: Vec<String>,
    },
    /// Resolve a parent from the selected runtime’s explicitly shared caller context.
    WorktreeResolveCallerParent(ruca_remote::CallerContext),
    /// Physically archive the exact clean managed checkout approved by the runtime owner.
    WorktreeArchive {
        #[arg(long)]
        worktree: String,
    },
    /// Recreate the explicitly approved archived checkout from its approved local branch commit.
    WorktreeRestore {
        #[arg(long)]
        worktree: String,
    },
    /// Retire one explicitly approved clean linked checkout while retaining its files.
    WorktreeRm {
        #[arg(long)]
        worktree: String,
    },
    /// Create the exact local Git checkout approved by the runtime owner.
    WorktreeCreate {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        base_branch: Option<String>,
        #[arg(long, conflicts_with = "no_parent")]
        parent_worktree: Option<String>,
        #[arg(long)]
        no_parent: bool,
        #[command(flatten)]
        context: ruca_remote::CallerContext,
    },
    /// Read generated names already reserved in a shared project.
    WorktreeRetiredNames {
        #[arg(long)]
        repo: String,
    },
    /// Scan a shared project for current local checkouts, including logically archived ones.
    WorktreeDetectedList {
        #[arg(long)]
        repo: String,
    },
    /// Preview the checkouts beneath an approved linked Git worktree, deepest first.
    WorktreePreviewNestedRemoval {
        #[arg(long)]
        worktree: String,
    },
    /// Declare the account currently selected on this desktop, or clear its recorded label.
    DeclareAccount {
        #[arg(long)]
        client_instance_id: Option<String>,
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        account_id: Option<String>,
        #[arg(long, requires = "account_id")]
        name: Option<String>,
        #[arg(long, requires = "account_id")]
        computer: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Keep this desktop installation present on an authenticated control socket until Ctrl-C.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    DeclareClient {
        client_instance_id: String,
    },
    /// List connected or recently disconnected desktops, optionally excluding this installation.
    PeerDesktops {
        #[arg(long)]
        client_instance_id: Option<String>,
    },
    /// Show the operating system of this authenticated runtime.
    HostPlatform,
    /// Search a consenting host's saved conversations.
    SearchSessions {
        query: String,
        #[arg(long, value_parser=["claude","codex","gemini","opencode","copilot"])]
        agent: Vec<String>,
        #[arg(long,conflicts_with_all=["workspace","project"])]
        path: Vec<String>,
        #[arg(long, conflicts_with = "project")]
        workspace: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long,value_parser=["relevance","newest"],default_value="relevance")]
        sort: String,
        #[arg(long)]
        since: Option<String>,
        #[arg(long,default_value_t=20,value_parser=clap::value_parser!(u16).range(1..=100))]
        limit: u16,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Read the host's consent and index counts or change consent when authorized.
    SessionSearchStatus {
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        #[arg(long)]
        disable: bool,
    },
    /// Return the host's CLI resume arguments without launching a provider.
    SessionResume {
        file_path: String,
        #[arg(long,value_parser=["codex","claude","gemini","copilot"])]
        agent: String,
        #[arg(long)]
        session_id: Option<String>,
    },
    /// Remove only the host-approved imported copy from the local history database.
    SessionRemoveImport {
        file_path: String,
        #[arg(long,value_parser=["codex","claude","gemini","opencode"])]
        agent: String,
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long)]
        version: String,
    },
    /// Prepare a saved history row for handoff on its execution host.
    SessionHandoff {
        /// Logical filePath returned by history-sessions.
        file_path: String,
        #[arg(long,value_parser=["claude","codex","gemini","opencode","opencode2","copilot"])]
        agent: String,
        #[arg(long)]
        session_id: Option<String>,
        /// Return focused and full continuation prompts.
        #[arg(long)]
        prompts: bool,
    },
    /// List the saved history rows this host shares, including their five most recent messages.
    HistorySessions {
        #[arg(long, conflicts_with="unlimited",value_parser=clap::value_parser!(u16).range(..=2000))]
        limit: Option<u16>,
        #[arg(long)]
        unlimited: bool,
        #[arg(long)]
        path: Vec<String>,
        #[arg(long, requires = "path")]
        scope_only: bool,
        #[arg(long)]
        after_fingerprint: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// Resolve the titles of sessions approved by this host.
    SessionTitles {
        #[arg(long, value_parser = ["claude", "codex"])]
        agent: String,
        #[arg(required=true, num_args=1..=64)]
        ids: Vec<String>,
    },
    /// Browse names and directory types under the remote host's approved starting directory.
    BrowseServerDir {
        #[arg(default_value = "~")]
        path: String,
    },
    /// Read aggregate OS resources and the headless process's memory history.
    #[command(visible_alias = "diagnostics-memory")]
    HostMemory,
    /// Read aggregate provider and review counters from the paired host.
    Stats,
    /// Introduce one chat on a verified peer to the selected local bot.
    ServerIntroduceChat {
        #[arg(long)]
        bot: uuid::Uuid,
        #[arg(long)]
        peer: String,
        #[arg(long)]
        root_session: uuid::Uuid,
    },
    /// List the peers allowed to send requests to this local bot.
    ServerAllowances {
        #[arg(long)]
        bot: uuid::Uuid,
    },
    /// Preapprove a host-selected peer for a host-selected bot.
    ServerAllow {
        #[arg(long)]
        bot: uuid::Uuid,
        #[arg(long)]
        peer: String,
    },
    /// Revoke a host-selected server key for this local bot.
    ServerDisallow {
        #[arg(long)]
        bot: uuid::Uuid,
        #[arg(long)]
        server_key: String,
    },
    /// Read incoming requests waiting for a decision on the approved bots.
    ServerAsks {
        #[arg(long)]
        bot: Option<uuid::Uuid>,
    },
    /// Decide an incoming request for a bot the host owner selected.
    ServerAskDecide {
        message: uuid::Uuid,
        #[arg(value_enum)]
        decision: ruca_remote::ServerAskDecision,
    },
    /// Inspect the paired host's scheduled and event work pause.
    AutomaticWorkStatus,
    /// Resume the scheduler on a host that grants this runtime permission.
    AutomaticWorkResume,
    /// Diagnose developer tools and free disk space in an approved workspace on the paired host.
    EnvironmentDoctor {
        #[arg(long)]
        path: String,
    },
    /// List the built-in model choices for an installed workspace agent.
    AgentModels(ruca_remote::preflight::AgentModels),
    /// Identify a registered repository's review provider from its approved Git remotes.
    DetectReviewProvider {
        #[arg(allow_hyphen_values = true)]
        repo: String,
    },
    /// Select the GitHub issue source for a registered local project.
    GithubRepoIssueSource {
        #[arg(allow_hyphen_values = true)]
        repo: String,
        #[arg(long,value_parser=["auto","origin","upstream"])]
        preference: Option<String>,
    },
    /// Manage a generated branch name on a host-approved linked checkout.
    AutoName(ruca_remote::auto_name::Request),
    /// Check Git, gh and glab availability and any enabled authentication probes.
    Preflight {
        /// Refresh the 30-second host cache.
        #[arg(long)]
        force: bool,
    },
    /// Check the host-approved glab login for gitlab.com without reading CLI output.
    GitlabDiagnoseAuth,
    /// List agent IDs available on the host's PATH.
    HostAgents {
        #[arg(long)]
        refresh: bool,
        #[command(flatten)]
        scope: ruca_remote::AgentScope,
    },
    /// Refresh launcher discovery and show where the executable search path came from.
    RefreshAgents {
        #[command(flatten)]
        scope: ruca_remote::AgentScope,
    },
    /// Resolve the launcher's execution host and workspace kind for an approved repository.
    ProjectLaunchContext {
        #[arg(allow_hyphen_values = true)]
        repo: String,
    },
    /// List installed agent IDs and the owner's picker preferences on the selected host.
    InstalledAgents {
        #[command(flatten)]
        scope: ruca_remote::AgentScope,
    },
    /// Check PowerShell 7 availability on the paired Windows host.
    HostPwshAvailable,
    /// Check Git for Windows Bash availability on the paired host.
    HostGitBashAvailable,
    /// Check WSL status on the paired host.
    HostWslAvailable,
    /// Read registered WSL distribution names from the paired host.
    HostWslDistros,
    /// Read explicitly registered SSH destinations on the paired host.
    #[command(visible_alias = "ssh-editable-targets")]
    SshTargets,
    /// List agent IDs reported by an already connected and approved SSH runtime.
    SshAgents {
        target: String,
    },
    /// Inspect Windows terminal and WSL capabilities over the approved live SSH connection.
    SshTerminalCapabilities {
        target: String,
    },
    /// Forget one exact SSH registration approved for removal by this host's owner.
    SshRemove {
        target: String,
    },
    /// Register an exact SSH destination preapproved by the paired host owner.
    SshAddTarget {
        target: String,
        #[arg(long)]
        address: String,
    },
    /// Move an approved SSH registration to its owner's chosen address while preserving its current label.
    SshUpdateAddress {
        target: String,
        #[arg(long)]
        address: String,
        #[arg(long)]
        label: Option<String>,
    },
    /// Change the display label of a registered SSH address approved by the host owner.
    SshUpdateLabel {
        target: String,
        label: String,
        #[arg(long)]
        address: String,
    },
    /// Read the current connection state for an owner-approved SSH destination.
    SshState {
        target: String,
    },
    /// Open or reuse the host's pinned connection to an owner-approved SSH destination.
    SshConnect {
        target: String,
    },
    /// Browse a directory on an approved, connected SSH target. Use ~ for its shared root.
    SshBrowseDir {
        target: String,
        path: String,
    },
    /// Read the names and IDs of registered SSH destinations.
    SshTargetSummaries,
    /// Read the last displayed labels for removed SSH destinations.
    SshRemovedTargetLabels,
    /// Read this host's suggested parent for new projects.
    DefaultCreateParent,
    GitAvailable,
    References {
        #[arg(long)]
        worktree: String,
    },
    FindReferences {
        query: String,
        #[arg(long, conflicts_with = "worktree")]
        repo: Option<String>,
        #[arg(long)]
        worktree: Option<String>,
        #[arg(long)]
        include_archived: bool,
        #[arg(long,default_value_t=50,value_parser=clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
    },
    /// Check out an existing local branch in an approved clean worktree.
    GitCheckout {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        branch: String,
    },
    /// Advance a clean branch to the reviewed local origin tracking commit.
    GitFastForward(AdvanceArgs),
    /// Preview or apply a single approved cherry-pick on a clean checkout.
    GitCherryPick(CommitActionArgs),
    /// Preview or revert a single approved commit with a new commit.
    GitRevert(CommitActionArgs),
    /// Apply, inspect or undo one explicitly approved local base sync.
    LocalBaseSync(ruca_remote::local_base_sync::Request),
    /// Fetch the reviewed origin branch and fast-forward only to the exact approved commit.
    GitPull(AdvanceArgs),
    /// Switch the approved worktree to an existing local branch.
    GitSwitchBranch {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        name: String,
    },
    /// Create a local branch at a full Git object ID without switching the checkout.
    GitCreateBranch {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        name: String,
        #[arg(long, value_name = "FULL_OBJECT_ID")]
        start: String,
    },
    /// Complete one owner-approved, fully resolved two-parent merge.
    GitCompleteMerge {
        #[arg(long)]
        worktree: String,
    },
    /// Finish a single owner-approved cherry-pick or revert after resolving conflicts.
    GitSequencerContinue {
        #[arg(long)]
        worktree: String,
        #[arg(long, value_parser = ["cherry-pick", "revert"])]
        operation: String,
    },
    /// Abort the owner-approved merge and discard its conflict resolutions.
    GitAbortMerge {
        #[arg(long)]
        worktree: String,
        /// `operationRunIdentity` from the `git.status` reply you reviewed.
        #[arg(long)]
        expected_run_identity: Option<String>,
    },
    /// Abort the owner-approved cherry-pick or revert and discard its conflict resolutions.
    GitSequencerAbort {
        #[arg(long)]
        worktree: String,
        #[arg(long, value_parser = ["cherry-pick", "revert"])]
        operation: String,
        /// `operationRunIdentity` from the `git.status` reply you reviewed.
        #[arg(long)]
        expected_run_identity: Option<String>,
    },
    /// Abort the owner-approved rebase and return to the branch as it was before.
    GitAbortRebase {
        #[arg(long)]
        worktree: String,
        /// `operationRunIdentity` from the `git.status` reply you reviewed.
        #[arg(long)]
        expected_run_identity: Option<String>,
    },
    /// Inspect the owner-approved rebase, or continue it from exactly the stop you inspected.
    GitContinueRebase {
        #[arg(long)]
        worktree: String,
        /// Read the current stop without changing anything.
        #[arg(
            long,
            conflicts_with = "RebaseStop",
            required_unless_present = "RebaseStop"
        )]
        inspect: bool,
        #[command(flatten)]
        stop: Option<RebaseStop>,
    },
    /// Commit the exact staged snapshot that the owner approved.
    GitCommit {
        #[arg(long)]
        worktree: String,
        #[arg(long, allow_hyphen_values = true)]
        message: String,
    },
    /// Apply the owner's approved resolution to one conflicted path.
    GitResolveConflict {
        #[arg(long)]
        worktree: String,
        #[arg(long, allow_hyphen_values = true)]
        path: String,
        #[arg(long,value_parser=["mark_resolved","keep_file","keep_deletion"])]
        resolution: String,
    },
    /// Stage one or more exact worktree-relative files.
    GitStage {
        #[arg(long)]
        worktree: String,
        #[arg(
            long = "path",
            required_unless_present = "scope",
            conflicts_with = "scope",
            allow_hyphen_values = true
        )]
        paths: Vec<String>,
        /// Select all changes or only tracked working changes.
        #[arg(long, value_parser=["all","tracked"])]
        scope: Option<String>,
    },
    /// Restore approved working files from the index or move selected untracked files into recovery.
    GitDiscard {
        #[arg(long)]
        worktree: String,
        #[arg(long = "path", required = true, allow_hyphen_values = true)]
        paths: Vec<String>,
    },
    /// Unstage one or more exact files, leaving working file contents intact.
    GitUnstage {
        #[arg(long)]
        worktree: String,
        #[arg(long = "path", required = true, allow_hyphen_values = true)]
        paths: Vec<String>,
    },
    /// Report Ruca mutations in progress in the shared worktree.
    GitMutationInFlight {
        #[arg(long)]
        worktree: String,
    },
    /// Inspect ignored files at risk when the selected worktree is removed.
    GitAtRiskLocalFiles {
        #[arg(long)]
        worktree: String,
    },
    /// Read working changes or the staged gitlink range in an approved initialized submodule.
    GitSubmoduleStatus {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        #[arg(long, value_parser = ["staged","unstaged","untracked"])]
        area: Option<String>,
    },
    /// Inspect the shared worktree's current conflict operation.
    GitConflictOperation {
        #[arg(long)]
        worktree: String,
    },
    /// Update one approved origin tracking branch without switching the checkout.
    GitFetch {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        branch: String,
    },
    /// Refresh one approved origin branch as the base for a new worktree.
    WorktreePrefetch {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        branch: String,
    },
    /// Fetch the approved GitHub PR or GitLab MR head and print its exact commit.
    WorktreeReviewBase {
        #[arg(long)]
        repo: String,
        #[arg(long,conflicts_with="mr",required_unless_present="mr",value_parser=clap::value_parser!(u32).range(1..))]
        pr: Option<u32>,
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
        mr: Option<u32>,
    },
    /// Check availability of the Ollama model selected by this host.
    GitDraftModels {
        #[arg(long)]
        worktree: String,
    },
    /// Draft a commit from staged changes, or a PR from a local base branch.
    GitDraft {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        review_base: Option<String>,
        #[arg(long)]
        generation_id: Option<uuid::Uuid>,
        /// Emit response fragments as JSON lines on stderr.
        #[arg(long)]
        stream: bool,
    },
    /// Cancel an in-progress draft by UUID. Use --review for a PR draft.
    GitCancelDraft {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        review: bool,
        #[arg(long)]
        generation_id: uuid::Uuid,
    },
    GitStatus {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        ignored: bool,
        #[arg(long, alias = "include-line-stats")]
        line_stats: bool,
        #[arg(long)]
        reuse_line_stats: bool,
        #[arg(long)]
        branch_line_total_merge_base: Option<String>,
        #[arg(long)]
        bypass_effective_upstream_negative_cache: bool,
        #[arg(long,value_parser=["interactive","status","background"])]
        admission_tier: Option<String>,
    },
    /// Compare HEAD to its locally known upstream or the specified remote-tracking branch.
    GitUpstreamStatus {
        #[arg(long)]
        worktree: String,
        #[arg(long, requires = "push_branch")]
        push_remote: Option<String>,
        #[arg(long, requires = "push_remote")]
        push_branch: Option<String>,
    },
    /// Return ignored untracked paths from the given worktree-relative names.
    GitCheckIgnored {
        #[arg(long)]
        worktree: String,
        #[arg(long = "path", allow_hyphen_values = true)]
        paths: Vec<String>,
    },
    /// Print the public forge URL for a file and line interval in a shared checkout.
    GitRemoteFileUrl {
        #[arg(long)]
        worktree: String,
        path: String,
        #[arg(long)]
        line: u32,
        #[arg(long)]
        end_line: Option<u32>,
    },
    /// Print the public forge URL for a commit in a shared checkout.
    GitRemoteCommitUrl {
        #[arg(long)]
        worktree: String,
        sha: String,
    },
    /// Search local branches, remote-tracking refs and commit tags.
    GitRefs {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        query: Option<String>,
    },
    /// Compare the shared branch's HEAD with its merge base.
    GitBranchCompare {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        base_ref: String,
        #[arg(long, value_parser=["interactive","status","background"])]
        admission_tier: Option<String>,
    },
    /// List files changed by a commit relative to its first parent.
    GitCommitCompare {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        commit: String,
    },
    GitBranches {
        #[arg(long)]
        worktree: String,
    },
    GitHistory {
        #[arg(long)]
        worktree: String,
        #[arg(long,value_parser=clap::value_parser!(u16).range(1..=200))]
        limit: Option<u16>,
        #[arg(long,value_parser=clap::value_parser!(u32).range(0..=10000))]
        skip: Option<u32>,
        #[arg(long = "ref", conflicts_with = "all")]
        refs: Vec<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        base_ref: Option<String>,
        #[arg(long, requires = "base_ref", conflicts_with_all = ["all", "refs", "token"])]
        branch_only: bool,
    },
    /// Compare index to working file, HEAD to working file, or HEAD to index.
    GitDiff {
        #[arg(long)]
        worktree: String,
        #[arg(long, allow_hyphen_values = true)]
        path: String,
        #[arg(long, conflicts_with = "compare_against_head")]
        staged: bool,
        #[arg(long)]
        compare_against_head: bool,
        #[arg(long, requires = "staged", allow_hyphen_values = true)]
        old_path: Option<String>,
    },
    /// Read a file on both sides of a pinned branch comparison.
    GitBranchDiff {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        merge_base: String,
        #[arg(long)]
        head: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        old_path: Option<String>,
    },
    GitCommitDiff {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        commit: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        path: String,
        #[arg(long)]
        old_path: Option<String>,
    },
    GitBlame {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        known_head: Option<String>,
    },
    /// Check a Git URL's proposed clone folder in the selected destination host's approved parent.
    RepoCheckCloneTarget {
        #[arg(long)]
        url: String,
        #[arg(long)]
        destination: String,
        #[arg(long)]
        folder_name: Option<String>,
    },
    /// Clone an operator-approved source under an exact destination parent.
    RepoClone {
        #[arg(long)]
        url: String,
        #[arg(long)]
        destination: String,
        #[arg(long)]
        folder_name: Option<String>,
        /// Allow Ctrl+C to request a stop before the approved checkout is published.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        #[arg(long)]
        cancellable: bool,
        /// Optional fresh UUID for this connection. Generated by default.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        #[arg(long, requires = "cancellable")]
        operation_id: Option<uuid::Uuid>,
    },
    /// Create and register this exact approved project on the destination runtime.
    RepoCreate {
        parent: String,
        name: String,
        #[arg(long, default_value="git",value_parser=["git","folder"])]
        kind: String,
    },
    /// Hide a project in the catalog without unregistering it.
    RepoHide {
        #[arg(long, allow_hyphen_values = true)]
        id: String,
    },
    /// Restore a hidden project to visible lists.
    RepoUnhide {
        #[arg(long, allow_hyphen_values = true)]
        id: String,
    },
    /// Reorder only selected project slots. Repeat --id in the new order.
    RepoReorder {
        #[arg(long = "id", required = true, allow_hyphen_values = true)]
        ids: Vec<String>,
    },
    /// Forget an approved project and its catalog metadata. Keeps files on disk.
    RepoUnregister {
        #[arg(long, allow_hyphen_values = true)]
        id: String,
    },
    /// Set the active workspace for the host's CLI, without changing desktop windows.
    WorktreeActivate {
        #[arg(long, allow_hyphen_values = true)]
        worktree: String,
    },
    /// Register the exact existing project approved on the destination runtime.
    RepoAdd {
        path: String,
        #[arg(long, default_value="git", value_parser=["git","folder"])]
        kind: String,
        #[arg(long)]
        display_name: Option<String>,
    },
    /// Read setup and archive candidates from an explicitly shared project.
    RepoSetupScriptImports {
        #[arg(long)]
        repo: String,
    },
    /// Set the private issue command text, or select the shared command with --clear.
    RepoWriteIssueCommand {
        #[arg(long)]
        repo: String,
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        input: Option<PathBuf>,
        #[arg(long)]
        clear: bool,
    },
    /// Inspect shared setup/archive commands and their review hashes for the installed checkout.
    RepoHooks {
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        source: ruca_remote::HookSourceArgs,
    },
    /// Check whether this checkout contains a readable hook configuration.
    RepoHooksCheck {
        #[arg(long)]
        repo: String,
        #[command(flatten)]
        source: ruca_remote::HookSourceArgs,
    },
    /// Read issue command sources explicitly shared by the project owner.
    RepoIssueCommand {
        #[arg(long)]
        repo: String,
    },
    /// Set the default branch, tag or full commit used for new worktrees of an approved project.
    RepoSetBaseRef {
        #[arg(long)]
        repo: String,
        #[arg(value_name = "REF")]
        name: String,
    },
    /// List labels from the shared GitHub repository.
    GithubLabels(GithubRepository),
    /// List assignable users from the shared GitHub repository.
    GithubAssignees {
        #[command(flatten)]
        repository: GithubRepository,
        #[arg(long = "seed-login")]
        seed_logins: Vec<String>,
    },
    /// Select an owner-approved GitHub CLI login for a project, or clear its binding.
    RepoGithubLogin {
        #[arg(long)]
        repo: String,
        #[arg(
            long,
            requires = "user",
            required_unless_present = "clear",
            conflicts_with = "clear"
        )]
        host: Option<String>,
        #[arg(long, requires = "host", conflicts_with = "clear")]
        user: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// List GitHub CLI logins on the registered repository's host.
    GithubBindableAccounts {
        #[arg(allow_hyphen_values = true)]
        repo: String,
        #[arg(long)]
        refresh_capability: bool,
    },
    /// Confirm that GitHub CLI can use a particular stored login for the registered repository.
    GithubValidateAccount {
        #[arg(allow_hyphen_values = true)]
        repo: String,
        host: String,
        user: String,
    },
    /// Discover project titles and links for an explicitly approved GitHub account.
    GithubProjectsAccessible {
        #[arg(long)]
        host: Option<String>,
    },
    /// Set one existing item field in a separately approved GitHub Project.
    GithubProjectUpdateItemField {
        #[command(flatten)]
        cell: ruca_remote::GithubProjectCell,
        /// Typed field value, e.g. '{"kind":"text","text":"Ready"}'.
        #[arg(long, value_parser=|s: &str| serde_json::from_str::<serde_json::Value>(s))]
        value: serde_json::Value,
    },
    /// Clear one existing item field in a separately approved GitHub Project.
    GithubProjectClearItemField(ruca_remote::GithubProjectCell),
    /// Read the configured fields and ordered items from one separately approved project.
    GithubProjectTable(ruca_remote::GithubProjectTable),
    /// List every view of an explicitly shared GitHub Project v2.
    GithubProjectViews(ruca_remote::GithubProjectViews),
    /// Resolve a link or owner/number reference for an explicitly shared GitHub Project v2.
    GithubProjectResolveRef(ruca_remote::GithubProjectReference),
    /// Set or clear one issue's type in a separately approved GitHub repository.
    GithubUpdateIssueType {
        #[arg(long)]
        owner: String,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        host: Option<String>,
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..=i32::MAX as i64))]
        number: u32,
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        type_id: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// List issue types for an explicitly shared GitHub repository.
    GithubIssueTypes {
        #[arg(long)]
        owner: String,
        #[arg(long)]
        repo: String,
        #[arg(long)]
        host: Option<String>,
    },
    /// Inspect whether the approved checkout can open a pull or merge request.
    HostedReviewEligibility(ruca_remote::HostedReviewEligibility),
    /// Read the approved project's pull or merge request for a local branch.
    HostedReviewForBranch(ruca_remote::HostedBranch),
    /// Open one pull or merge request for a published branch in an explicitly approved checkout.
    HostedReviewCreate {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        worktree: Option<String>,
        #[arg(long, default_value = "github")]
        provider: String,
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: Option<String>,
        #[arg(long)]
        title: String,
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// Local UTF-8 Markdown file or - for stdin.
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        draft: bool,
        #[arg(long)]
        use_template: bool,
    },
    /// Create or reuse one published child PR above its open parent in an explicitly approved checkout.
    HostedReviewCreateStacked {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        worktree: Option<String>,
        #[arg(long, default_value = "github")]
        provider: String,
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: String,
        #[arg(long)]
        title: String,
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// Local UTF-8 Markdown file or - for stdin.
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        draft: bool,
        #[arg(long)]
        use_template: bool,
    },
    /// Read queue policy and membership for a PR in an approved GitHub project.
    GithubPrMergeQueue {
        #[arg(long)]
        repo: String,
        #[arg(long, value_parser=clap::value_parser!(u64).range(1..=2_147_483_647))]
        pr_number: u64,
        #[arg(long, alias = "commit")]
        head_sha: Option<String>,
        #[arg(long)]
        pr_repo: Option<String>,
    },
    /// Read the approved GitLab issue page.
    GitlabListIssues {
        #[arg(long)]
        repo: String,
        #[arg(long,value_parser=["opened","closed","all"])]
        state: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        assignee: Option<String>,
    },
    /// Read the approved GitLab merge request page.
    GitlabListMrs {
        #[arg(long)]
        repo: String,
        #[arg(long,value_parser=["opened","merged","closed","all"])]
        state: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        #[arg(long)]
        per_page: Option<u32>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long,value_parser=["authored","reviewing"])]
        involvement: Option<String>,
    },
    /// Read the approved GitLab combined work item page.
    GitlabListWorkItems {
        #[arg(long)]
        repo: String,
        #[arg(long,value_parser=["opened","merged","closed","all"])]
        state: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        #[arg(long)]
        per_page: Option<u32>,
        #[arg(long)]
        query: Option<String>,
    },
    /// Post a text note to one approved GitLab issue.
    GitlabAddIssueComment(GitlabComment),
    /// Post a text note to one approved GitLab merge request.
    GitlabAddMrComment(GitlabComment),
    /// Comment on a verified new-side added line in the latest approved merge request diff.
    GitlabAddMrInlineComment {
        #[command(flatten)]
        comment: GitlabComment,
        #[arg(long)]
        file: String,
        #[arg(long)]
        old_file: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..))]
        line: u32,
        #[arg(long)]
        base_sha: String,
        #[arg(long)]
        start_sha: String,
        #[arg(long)]
        head_sha: String,
    },
    /// List issue and merge request to-dos for one approved GitLab project.
    GitlabTodos {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        done: bool,
        #[arg(long,default_value_t=1,value_parser=clap::value_parser!(u32).range(1..))]
        page: u32,
        #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Read one UTF-8 page or the final 16 KiB of an approved GitLab job log.
    GitlabJobTrace {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        job_id: u64,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, conflicts_with = "offset")]
        log_excerpt: bool,
    },
    /// Retry the exact failed or canceled job selected by the host operator.
    GitlabRetryJob {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        job_id: u64,
        #[arg(long)]
        pipeline_id: u64,
    },
    /// Change exact host-approved GitHub issues and PRs with a request UUID.
    GithubChange(ruca_remote::github_change::Request),
    /// Read selected GitHub issues, PRs, fields and changed files.
    Github(ruca_remote::github_items::Request),
    /// Read the REST quota of the explicitly shared GitLab account.
    GitlabRateLimit {
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// List the names of labels in an approved GitLab project.
    GitlabListLabels {
        #[arg(long)]
        repo: String,
    },
    /// List inherited and direct assignable members of an approved GitLab project.
    GitlabListAssignableUsers {
        #[arg(long)]
        repo: String,
    },
    /// Create one issue, printing its retry UUID to standard error before sending.
    GitlabCreateIssue {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        title: String,
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<std::path::PathBuf>,
        #[arg(long)]
        request_id: Option<uuid::Uuid>,
    },
    /// Change the title, description, state, labels or individual assignees of an approved issue.
    GitlabUpdateIssue {
        #[command(flatten)]
        fields: GitlabEditFields,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        number: u64,
        #[arg(long,value_parser=["opened","closed"])]
        state: Option<String>,
        #[arg(long)]
        add_assignee: Vec<String>,
        #[arg(long)]
        remove_assignee: Vec<String>,
    },
    /// Change merge request metadata or mark it ready in an approved GitLab project.
    GitlabUpdateMr {
        #[command(flatten)]
        fields: GitlabEditFields,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        iid: u64,
        #[arg(long)]
        ready_for_review: bool,
    },
    /// Merge an approved GitLab merge request at its reviewed source revision.
    GitlabMergeMr {
        #[arg(long)]
        repo: String,
        #[arg(long, requires = "path")]
        host: Option<String>,
        #[arg(long, requires = "host")]
        path: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        iid: u64,
        #[arg(long, value_parser=["merge","squash"], default_value="merge")]
        method: String,
        /// Require the source revision observed during review.
        #[arg(long)]
        expected_head: Option<String>,
    },
    /// Close or reopen a merge request in an approved GitLab project.
    GitlabUpdateMrState {
        #[arg(long)]
        repo: String,
        #[arg(long, requires = "path")]
        host: Option<String>,
        #[arg(long, requires = "host")]
        path: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        iid: u64,
        #[arg(long, value_parser=["opened","closed"])]
        state: String,
    },
    /// Replace or clear one approved merge request's reviewers.
    GitlabUpdateMrReviewers {
        #[arg(long)]
        repo: String,
        #[arg(long, requires = "path")]
        host: Option<String>,
        #[arg(long, requires = "host")]
        path: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        iid: u64,
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        reviewer: Vec<u64>,
        #[arg(long)]
        clear: bool,
    },
    /// Resolve or reopen a discussion on one approved GitLab merge request.
    GitlabResolveMrDiscussion {
        #[arg(long)]
        repo: String,
        #[arg(long, requires = "path")]
        host: Option<String>,
        #[arg(long, requires = "host")]
        path: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        iid: u64,
        #[arg(long)]
        discussion_id: String,
        #[arg(long,action=clap::ArgAction::Set)]
        resolved: bool,
    },
    /// Read a selected GitLab issue or MR with its discussions and optional review details.
    GitlabWorkItemDetails {
        #[arg(long)]
        repo: String,
        #[arg(long, requires = "path")]
        host: Option<String>,
        #[arg(long, requires = "host")]
        path: Option<String>,
        #[arg(long,value_parser=["issue","mr"])]
        kind: String,
        #[arg(long)]
        iid: u64,
        #[arg(long)]
        skip_review_details: bool,
        #[arg(long,action=clap::ArgAction::Set)]
        mark_viewer_comments: Option<bool>,
    },
    /// Read one GitLab issue or MR card by host, project and IID.
    GitlabWorkItemByPath {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        host: String,
        #[arg(long)]
        path: String,
        #[arg(long,value_parser=["issue","mr"])]
        kind: String,
        #[arg(long)]
        iid: u64,
    },
    /// List an approved GitHub project's checks for the current head of a pull request.
    GithubPrChecks {
        #[arg(long)]
        repo: String,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        pr_number: u64,
        #[arg(long, alias = "commit")]
        head_sha: Option<String>,
        #[arg(long)]
        pr_repo: Option<String>,
        #[arg(long)]
        no_cache: bool,
        #[arg(long)]
        user_refresh: bool,
        #[arg(long,value_parser=["visible","active","post-push","manual","swr"])]
        reason: Option<String>,
    },
    /// Read a shared GitHub check's annotations and failed workflow job excerpts.
    GithubPrCheckDetails {
        #[arg(long)]
        repo: String,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        check_run: Option<u64>,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        workflow_run: Option<u64>,
        #[arg(long)]
        check_name: Option<String>,
        #[arg(long)]
        url: Option<String>,
        /// Confirm this OWNER/REPO matches the operator-approved GitHub.com origin.
        #[arg(long)]
        pr_repo: Option<String>,
    },
    /// Search local branches and remote-tracking refs in an approved primary project.
    RepoSearchRefs {
        #[arg(long)]
        repo: String,
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long,value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
        limit: Option<u64>,
        #[arg(long,value_parser=["remote"])]
        namespace: Option<String>,
    },
    /// Inspect the inferred Git base and number of configured remotes.
    RepoBaseRefDefault {
        #[arg(long)]
        repo: String,
    },
    /// Save a sparse preset in the host profile. Pass its current ID to edit or rename it.
    RepoSaveSparsePreset {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        id: Option<uuid::Uuid>,
        #[arg(long)]
        name: String,
        #[arg(required = true)]
        directories: Vec<String>,
    },
    /// Remove one saved sparse preset by its stable ID.
    RepoRemoveSparsePreset {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        id: uuid::Uuid,
    },
    /// List saved sparse checkout directory presets for an explicitly shared project.
    RepoSparsePresets {
        #[arg(long)]
        repo: String,
    },
    Repository {
        selector: String,
    },
    Worktree {
        selector: String,
    },
    /// List sessions in explicitly shared terminal workspaces.
    Terminals {
        #[arg(long)]
        worktree: Option<String>,
        #[arg(long,value_parser=clap::value_parser!(u16).range(1..=1000))]
        limit: Option<u16>,
        #[arg(long)]
        preview: bool,
    },
    /// Request local review of a new browser tab. Stay connected for the decision.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Browser(ruca_remote::browser::Options),
    /// Watch shared chats, turn completions, agent availability, accounts, workers or approvals.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Watch(ruca_remote::watch::Options),
    /// Follow up to four shared terminals over one encrypted binary connection.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    TerminalMultiplex {
        #[arg(long = "terminal", required = true)]
        terminals: Vec<uuid::Uuid>,
    },
    /// Follow scrollback and live terminal bytes until exit, emitting one JSON event per line.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    TerminalFollow {
        terminal: uuid::Uuid,
        /// Number of resubscription attempts after losing a live stream (0–8).
        #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..=8))]
        reconnect: u8,
        /// Stream the retained raw PTY journal from this byte offset (base64 JSON).
        #[arg(long, value_parser = clap::value_parser!(u64).range(..=i64::MAX as u64))]
        after_byte: Option<u64>,
    },
    /// Save an owner-approved terminal text file at a previously reviewed SHA-256.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    TerminalFileWrite {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        terminal: uuid::Uuid,
        #[arg(long)]
        path: String,
        #[arg(long)]
        expected_sha256: String,
        #[arg(long)]
        input: PathBuf,
    },
    /// Resolve a link printed by an approved live PTY and optionally read it on the same socket.
    TerminalFile {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        terminal: uuid::Uuid,
        #[arg(long)]
        path: String,
        #[arg(long, value_enum, default_value = "resolve")]
        view: ruca_remote::TerminalFileView,
        #[arg(long)]
        offset: Option<u64>,
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..=524288))]
        length: Option<u32>,
    },
    /// Return the first live interactive PTY among the selected terminal shares.
    TerminalResolveActive {
        #[arg(long)]
        worktree: Option<String>,
        /// Require exactly one identifiable live interactive terminal.
        #[arg(long)]
        require_unambiguous: bool,
    },
    /// Retry the operator-selected, previously approved provider resume terminal.
    TerminalRestore {
        worktree: String,
        source: uuid::Uuid,
    },
    /// Start the host-approved PTY command; retry using the same UUID to recover the original terminal.
    TerminalCreate {
        worktree: String,
        #[arg(long)]
        request_id: uuid::Uuid,
    },
    /// Inspect the selected terminal and retained history range without returning its output.
    TerminalRecovery {
        worktree: String,
        terminal: uuid::Uuid,
    },
    /// Reconnect to an approved PTY or identify its retained history. Never rerun its command.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    TerminalRecoverPane {
        /// Exact worktreeId from the original terminal-show result.
        worktree_id: String,
        /// Original terminal handle (UUID).
        terminal: uuid::Uuid,
        /// Print the pane status, then follow read-only screen events on this connection.
        #[arg(long)]
        follow: bool,
        /// Resume at the last nextOffset, receiving base64 bytes instead of screen events.
        #[arg(long, requires="follow", value_parser=clap::value_parser!(u64).range(..=i64::MAX as u64))]
        after_byte: Option<u64>,
    },
    /// Preview sleep. Repeat with --approval to apply, or add --cancel to discard the preview.
    WorktreeSleep {
        worktree: String,
        #[arg(long)]
        approval: Option<uuid::Uuid>,
        #[arg(long, requires = "approval")]
        cancel: bool,
        /// Include exactly the idle chats approved at host startup.
        #[arg(long)]
        mark_chats_asleep: bool,
    },
    /// Preview the operator-selected group of live PTYs. Supply --approval to stop the reviewed set.
    TerminalStop {
        worktree: String,
        #[arg(long)]
        approval: Option<uuid::Uuid>,
    },
    /// Stop the named interactive PTY and verify the remaining live set.
    TerminalStopExact {
        worktree: String,
        terminal: uuid::Uuid,
        /// Allow other interactive PTYs in the worktree to keep running.
        #[arg(long)]
        target_only: bool,
    },
    /// Check whether a shared interactive terminal handle is still live.
    TerminalResolveIdentity {
        terminal: String,
    },
    /// Check the original program and optional direct child-process evidence.
    TerminalInspectProcess {
        terminal: uuid::Uuid,
        #[arg(long)]
        scan_children: bool,
    },
    /// Read a verified PTY launch agent without reading the transcript.
    TerminalAgentStatus {
        terminal: uuid::Uuid,
    },
    /// Wait up to ten seconds for an interactive PTY to exit. Check wait.satisfied.
    TerminalWait {
        terminal: uuid::Uuid,
        #[arg(long,default_value_t=10000,value_parser=clap::value_parser!(u64).range(0..=10000))]
        timeout_ms: u64,
    },
    /// Read profile-wide terminal capacity without listing session IDs.
    TerminalLimit,
    /// Set the PTY limit using the daemonNonce from terminal-limit.
    TerminalSetLimit {
        #[arg(value_parser=clap::value_parser!(u16).range(1..=4096))]
        max_terminals: u16,
        #[arg(long)]
        daemon_nonce: String,
    },
    /// Read the latest plain text using a shared terminal's scrollbackRef.
    TerminalScrollback {
        #[arg(long)]
        worktree: String,
        #[arg(long = "ref")]
        reference: String,
    },
    /// Ask the live worker to reset input modes without sending text.
    TerminalResetInputModes {
        terminal: uuid::Uuid,
        #[arg(long)]
        request_id: Option<uuid::Uuid>,
    },
    /// Show the session state, title and most recent screen preview.
    TerminalShow {
        terminal: String,
    },
    /// Read completed terminal lines after a cursor, the latest tail, or the rendered screen.
    TerminalRead {
        terminal: String,
        #[arg(long, conflicts_with = "screen")]
        cursor: Option<u64>,
        #[arg(long,value_parser=clap::value_parser!(u16).range(1..=2000))]
        limit: Option<u16>,
        #[arg(long)]
        screen: bool,
    },
    /// Send literal text and optional Enter or Ctrl+C to an explicitly controllable terminal.
    TerminalSend {
        terminal: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        enter: bool,
        #[arg(long)]
        interrupt: bool,
        /// Reuse this UUID on a retry to prevent duplicate input.
        #[arg(long)]
        request_id: Option<uuid::Uuid>,
    },
    /// Set the visible grid size or restore the size preceding this client's override.
    TerminalResize {
        terminal: String,
        #[arg(long, required_unless_present="restore", conflicts_with="restore", value_parser=clap::value_parser!(u16).range(8..=200))]
        rows: Option<u16>,
        #[arg(long, required_unless_present="restore", conflicts_with="restore", value_parser=clap::value_parser!(u16).range(20..=400))]
        cols: Option<u16>,
        #[arg(long)]
        restore: bool,
        /// Return an owner and generation for a guarded terminal-restore-fit.
        #[arg(long, conflicts_with_all = ["restore", "client_id"])]
        guarded: bool,
        /// Stable owner UUID for retrying a guarded resize with --request-id.
        // Clap waives a required argument when a conflicting option is
        // present. The owner itself must also exclude both legacy forms.
        #[arg(long, requires = "guarded", conflicts_with_all = ["restore", "client_id"])]
        owner: Option<uuid::Uuid>,
        #[arg(long, default_value = "ruca-remote")]
        client_id: String,
        #[arg(long)]
        request_id: Option<uuid::Uuid>,
    },
    /// Restore the original grid only if this exact guarded resize still owns it.
    TerminalRestoreFit {
        terminal: String,
        #[arg(long)]
        owner: uuid::Uuid,
        #[arg(long)]
        generation: uuid::Uuid,
        /// Reuse this UUID on a retry of this restore.
        #[arg(long)]
        request_id: Option<uuid::Uuid>,
    },
    /// List directories in a shared worktree. Use its catalog ID or absolute path.
    ReadDir {
        #[arg(long)]
        worktree: String,
        #[arg(long, default_value = "")]
        path: String,
        /// Resolve this path through owner-approved links inside the selected worktree.
        #[arg(long)]
        through_links: bool,
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..=5000))]
        limit: Option<u16>,
        #[arg(long)]
        after_name: Option<String>,
        #[arg(long, requires = "after_name")]
        after_directory: bool,
        /// Classify links to accessible directories in the same shared worktree.
        #[arg(long)]
        follow_symlinks: bool,
    },
    /// Read a page of a byte stream in a worktree with a binary sharing grant.
    ReadChunk {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=524288))]
        length: u32,
    },
    /// Preview text, an image or a PDF in the selected binary-shared worktree.
    ReadPreview {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
    },
    /// Read a whole chat image from the selected binary-shared worktree.
    ReadChatImage {
        #[arg(long)]
        worktree: String,
        /// A relative path or an absolute path inside the same worktree.
        #[arg(long)]
        path: String,
    },
    /// Read a document entry or authorized asset for preview.
    ReadDocPreview(DocPreview),
    /// Read a bounded page of a document entry or authorized asset.
    ReadDocPreviewChunk {
        #[command(flatten)]
        document: DocPreview,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=524288))]
        length: u32,
        /// Enable streaming for recognized audio and video extensions.
        #[arg(long)]
        media: bool,
    },
    /// Search UTF-8 project files, returning one-based UTF-16 match positions.
    SearchFiles {
        #[arg(long)]
        worktree: String,
        query: String,
        #[arg(long)]
        case_sensitive: bool,
        #[arg(long)]
        whole_word: bool,
        #[arg(long)]
        regex: bool,
        #[arg(long)]
        include: Option<String>,
        #[arg(long)]
        exclude: Option<String>,
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..=2000))]
        max_results: Option<u16>,
    },
    /// Find matching file paths in a shared worktree.
    SearchPaths {
        #[arg(long)]
        worktree: String,
        #[arg(default_value = "")]
        query: String,
        #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u8).range(1..=32))]
        limit: u8,
        #[arg(long)]
        quick_open: bool,
        #[arg(long, requires = "quick_open")]
        include_ignored: bool,
        #[arg(long, requires = "quick_open")]
        exclude: Vec<String>,
    },
    /// List file paths and their preview type.
    ListFiles {
        #[arg(long)]
        worktree: String,
    },
    /// List relative file paths, optionally testing a set of candidates against ignore rules.
    ListAllFiles {
        #[arg(long)]
        worktree: String,
        #[arg(long, value_parser = clap::value_parser!(u16).range(1..=5000))]
        max_results: Option<u16>,
        #[arg(long)]
        include_ignored: bool,
        #[arg(long)]
        exclude: Vec<String>,
        #[arg(long)]
        candidate: Vec<String>,
    },
    /// List Markdown documents in the shared worktree.
    ListMarkdownDocuments {
        #[arg(long)]
        worktree: String,
    },
    /// Check absolute paths under roots explicitly approved on this host.
    HostPathsExist {
        #[arg(long)]
        worktree: String,
        /// Treat a directory as absent.
        #[arg(long)]
        files_only: bool,
        #[arg(required=true,num_args=1..=128)]
        paths: Vec<String>,
    },
    /// Check the existence of up to 128 relative file or directory paths.
    PathsExist {
        #[arg(long)]
        worktree: String,
        #[arg(required = true, num_args = 1..=128)]
        paths: Vec<String>,
    },
    /// Format UTF-8 text using the formatter selected by the host owner. Pass - for stdin.
    FormatText {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        input: PathBuf,
    },
    /// Read a bounded UTF-8 file preview in a shared worktree.
    ReadFile {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        /// Resolve this path through owner-approved links inside the selected worktree.
        #[arg(long)]
        through_links: bool,
    },
    /// Read a PNG or JPEG by the opaque path from its upload receipt.
    ChatAttachmentPreview {
        path: String,
    },
    /// Read bytes by the opaque attachment path. Supply a previous snapshot to pin the body.
    ChatAttachmentRange {
        path: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long,default_value_t=65536,value_parser=clap::value_parser!(u32).range(1..=262144))]
        length: u32,
        #[arg(long)]
        snapshot: Option<String>,
    },
    /// Save a selected PNG or JPEG as a private temporary file on the runtime.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    ClipboardImage {
        path: PathBuf,
    },
    /// Release a temporary host image by its returned path.
    ReleaseImage {
        path: String,
    },
    /// Upload a local file to one approved chat. The receipt includes its attachment ID.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    ChatUpload {
        #[arg(long)]
        chat: uuid::Uuid,
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Upload one local directory into an absent remote folder, resuming a matching import.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    UploadFolder {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        input: PathBuf,
        /// Pause after acknowledging this many manifest entries. Omit on the resume command.
        #[arg(long)]
        stop_after: Option<usize>,
    },
    /// Send a local regular file as a new file in a worktree with an explicit upload grant.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    UploadFile {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        input: PathBuf,
        /// Abort if the submitted bytes differ from this lowercase SHA-256.
        #[arg(long)]
        sha256: Option<String>,
        /// Verify and reuse accepted bytes from an earlier connection.
        #[arg(long)]
        resumable: bool,
        /// Stage through this absolute byte count and leave the destination unpublished.
        #[arg(long, requires = "resumable")]
        stage_bytes: Option<u64>,
        /// Replace a regular destination only if its original bytes have this SHA-256.
        #[arg(long, requires = "resumable")]
        replace_sha256: Option<String>,
        /// Restore an absent destination if the host also granted resumable creation.
        #[arg(long, requires = "replace_sha256")]
        allow_missing: bool,
    },
    /// Copy a regular file into an absent destination in the same shared worktree.
    CopyFile(TransferFile),
    /// Publish one owner-approved directory tree to its exact unused path in a shared worktree.
    CopyDirectory(DirectoryTransfer),
    /// Move one owner-approved directory to its exact unused name in a shared worktree.
    RenameDirectory(DirectoryTransfer),
    /// Permanently delete the explicitly approved directory and its captured contents.
    DeleteDirectory {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        /// Confirm that files and subdirectories are to be permanently removed.
        #[arg(long, required = true)]
        recursive: bool,
    },
    /// Permanently remove one regular file explicitly approved at host startup.
    DeleteFile {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        /// Additional diskSignature or sha256:HEX; the host always checks its own captured bytes.
        #[arg(long)]
        expected_signature: Option<String>,
    },
    /// Rename a regular file into an absent destination in the same shared worktree.
    RenameFile(TransferFile),
    /// Create a new file, including missing parent directories. Never replaces an existing path.
    CreateFile {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
    },
    /// Create one new directory under an existing parent.
    CreateDir {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        /// Use the upstream files.createDirNoClobber method.
        #[arg(long)]
        no_clobber: bool,
    },
    /// Compute the complete text signature of a shared editable file up to 50 MiB.
    FileSignature {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
    },
    /// Atomically save existing text if its signature still matches a previous read.
    WriteFile {
        #[arg(long)]
        worktree: String,
        #[arg(long)]
        path: String,
        /// diskSignature from read-file.
        #[arg(long)]
        expected_signature: String,
        /// Restore a missing file when this worktree also has a create grant.
        #[arg(long)]
        allow_missing: bool,
        /// Use chunked saving when the original file exceeds 128 KiB. Large input files select it automatically.
        #[arg(long)]
        staged: bool,
        /// UTF-8 input file up to 50 MiB. Use - for an inline stdin edit up to 128 KiB.
        #[arg(long)]
        input: PathBuf,
    },
    /// Inspect the size, modification time and type of a shared path.
    Stat {
        #[arg(long)]
        worktree: String,
        #[arg(long, default_value = "")]
        path: String,
        /// Resolve this path through owner-approved links inside the selected worktree.
        #[arg(long)]
        through_links: bool,
    },
}

fn github_target(pr_repo: Option<&str>) -> anyhow::Result<Option<serde_json::Value>> {
    pr_repo
        .map(|s| {
            let parts: Vec<_> = s.split('/').collect();
            let (host, owner, repo) = match parts.as_slice() {
                [owner, repo] => (None, owner, repo),
                [host, owner, repo] if !host.is_empty() => (Some(host), owner, repo),
                _ => anyhow::bail!("Expected [HOST[:PORT]/]OWNER/REPO"),
            };
            anyhow::ensure!(
                !owner.is_empty() && !repo.is_empty(),
                "Expected [HOST[:PORT]/]OWNER/REPO"
            );
            Ok::<_, anyhow::Error>(serde_json::json!({"owner":owner,"repo":repo,"host":host}))
        })
        .transpose()
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    let is_shim = std::env::args_os().next().is_some_and(|p| {
        std::path::Path::new(&p)
            .file_name()
            .is_some_and(|n| n == "tmux")
    });
    #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
    let result = if is_shim {
        ruca_remote::agent_teams::shim().await
    } else {
        run(Cli::parse()).await
    };
    #[cfg(not(all(unix, not(any(target_os = "android", target_os = "ios")))))]
    let result = run(Cli::parse()).await;
    match result {
        Ok(true) => (),
        Ok(false) => std::process::exit(1),
        Err(error) => {
            eprintln!("ruca-remote: {error}");
            std::process::exit(1);
        }
    }
}

async fn run(cli: Cli) -> Result<bool> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let mut cli = cli;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if matches!(cli.query, Action::SshTest) {
        anyhow::ensure!(
            cli.wsl.is_none() && !cli.relay_mobile && cli.pairing_file == std::path::Path::new("-"),
            "Choose --ssh ADDRESS or --environment NAME for ssh-test"
        );
        let address = match (cli.environment.as_deref(), cli.ssh.as_deref()) {
            (None, Some(address)) => address.to_owned(),
            (Some(name), None) => ruca_workspace::Store::open_default()?
                .environments()?
                .remove(name)
                .and_then(|env| env.ssh)
                .ok_or_else(|| anyhow::anyhow!("Choose a saved SSH login"))?,
            _ => anyhow::bail!("Choose --ssh ADDRESS or --environment NAME for ssh-test"),
        };
        ruca_remote::ssh::test_login(&address).await?;
        serde_json::to_writer(
            io::stdout().lock(),
            &serde_json::json!({"connected":true,"ssh":address}),
        )?;
        println!();
        return Ok(true);
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if matches!(
        cli.query,
        Action::SshPrepare { .. } | Action::SshEnroll { .. } | Action::SshAttach { .. }
    ) {
        let store = ruca_workspace::Store::open_default()?;
        let (result, running) = match &cli.query {
            Action::SshPrepare {
                feed,
                public_key,
                update,
                pairing_out,
                activate,
                ..
            } => {
                let name = cli.environment.as_deref().ok_or_else(|| {
                    anyhow::anyhow!("Select a saved SSH login with --environment NAME")
                })?;
                if *activate {
                    let output = pairing_out
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("Choose a new pairing output file"))?;
                    ruca_remote::ssh::prepare::activate(
                        &store, name, feed, public_key, *update, output,
                    )
                    .await?
                } else {
                    ruca_remote::ssh::prepare::install(
                        &store,
                        name,
                        feed,
                        public_key,
                        *update,
                        pairing_out.as_deref(),
                    )
                    .await?
                }
            }
            Action::SshAttach {
                name,
                address,
                pairing_out,
            } => {
                anyhow::ensure!(
                    cli.environment.is_none()
                        && cli.ssh.is_none()
                        && cli.wsl.is_none()
                        && !cli.relay_mobile
                        && cli.pairing_file == std::path::Path::new("-"),
                    "Choose the saved name or new SSH login in ssh-attach"
                );
                (
                    ruca_remote::ssh::prepare::attach(
                        &store,
                        name,
                        address.as_deref(),
                        pairing_out,
                    )
                    .await?,
                    None,
                )
            }
            Action::SshEnroll {
                name,
                address,
                listen_port,
                feed,
                public_key,
                pairing_out,
            } => {
                anyhow::ensure!(
                    cli.environment.is_none()
                        && cli.ssh.is_none()
                        && cli.wsl.is_none()
                        && !cli.relay_mobile
                        && cli.pairing_file == std::path::Path::new("-"),
                    "Choose the SSH destination in ssh-enroll"
                );
                ruca_remote::ssh::prepare::enroll(
                    &store,
                    name,
                    address,
                    *listen_port,
                    feed,
                    public_key,
                    pairing_out,
                )
                .await?
            }
            _ => unreachable!(),
        };
        serde_json::to_writer_pretty(io::stdout().lock(), &result)?;
        println!();
        if let Some(session) = running {
            std::io::Write::flush(&mut io::stdout())?;
            session.wait().await?;
        }
        return Ok(true);
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if matches!(cli.query, Action::WslList | Action::WslPrepare { .. }) {
        anyhow::ensure!(
            cli.ssh.is_none()
                && cli.wsl.is_none()
                && !cli.relay_mobile
                && cli.environment.is_none()
                && (matches!(cli.query, Action::WslList)
                    || cli.pairing_file == std::path::Path::new("-")),
            "WSL management uses the local Windows account"
        );
        let result = match &cli.query {
            Action::WslPrepare {
                distro,
                feed,
                public_key,
                update,
            } => ruca_remote::wsl::prepare_guest(distro, feed, public_key, *update).await?,
            _ => serde_json::to_value(ruca_remote::wsl::distributions()?)?,
        };
        serde_json::to_writer_pretty(io::stdout().lock(), &result)?;
        println!();
        return Ok(true);
    }
    #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
    if let Action::WslStdio { target } = &cli.query {
        // A closed peer can leave Tokio's blocking stdin reader waiting. The bridge is a
        // dedicated subprocess, so exit immediately after flushing its final bytes.
        let result = ruca_remote::wsl::guest_stdio(target).await;
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }
    #[cfg(not(any(windows, target_os = "ios", target_os = "android")))]
    anyhow::ensure!(cli.wsl.is_none(), "Local WSL access requires Windows");
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let saved = if let Some(name) = &cli.environment {
        let env = ruca_workspace::Store::open_default()?
            .environments()?
            .remove(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown environment"))?;
        let offer = Offer::read_environment(&env)?;
        cli.ssh = env.ssh;
        cli.pairing_file = env.pairing_file;
        Some(offer)
    } else {
        None
    };
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let saved: Option<Offer> = None;
    let pairing_stdin = saved.is_none() && cli.pairing_file == std::path::Path::new("-");
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if cli.wsl.is_some() && pairing_stdin {
        use std::io::IsTerminal;
        anyhow::ensure!(
            !io::stdin().is_terminal(),
            "Use --pairing-file or redirect the runtime access link through stdin for WSL"
        );
    }
    let input = || -> Result<Box<dyn Read>> {
        Ok(if pairing_stdin {
            Box::new(io::stdin().lock())
        } else {
            Box::new(File::open(&cli.pairing_file)?)
        })
    };
    let runtime_offer = || -> Result<Offer> {
        match saved {
            Some(o) => Ok(o),
            None => Offer::read(input()?),
        }
    };

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let route = || {
        use ruca_remote::terminal_follow::Route;
        if let Some(alias) = cli.ssh.as_deref() {
            Route::Ssh(alias)
        } else if let Some(distro) = cli.wsl.as_deref() {
            Route::Wsl(distro)
        } else {
            Route::Direct
        }
    };

    use ruca_remote::GitOperation;
    let git_commit = matches!(
        &cli.query,
        Action::GitCommit { .. } | Action::GitCompleteMerge { .. }
    );
    let rebase_step = matches!(&cli.query, Action::GitContinueRebase { .. });
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let jira_output = match &cli.query {
        Action::JiraTasks(ruca_remote::jira_tasks::Request {
            command:
                ruca_remote::jira_tasks::Command::Image {
                    key,
                    attachment_id,
                    output: Some(path),
                },
            ..
        }) => Some((key.clone(), attachment_id.clone(), path.clone())),
        _ => None,
    };
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let avatar_output = match &cli.query {
        Action::Bot {
            command: ruca_remote::bots::Command::Avatar { output, .. },
        } => output.clone(),
        _ => None,
    };
    let request = match cli.query {
        #[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
        Action::AgentTeams(action) => {
            anyhow::ensure!(
                !cli.relay_mobile && cli.environment.is_none() && cli.wsl.is_none(),
                "Use the named runtime pairing file and optional SSH route for team commands"
            );
            return ruca_remote::agent_teams::execute(
                action,
                &cli.pairing_file,
                cli.ssh.as_deref(),
            )
            .await;
        }

        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::AgentCliUpdate { action } => {
            use std::io::Write;
            anyhow::ensure!(!cli.relay_mobile, "Agent updates require a runtime pairing");
            return ruca_remote::agent_updates::execute(
                runtime_offer()?,
                route(),
                action,
                |event| {
                    let mut out = io::stdout().lock();
                    serde_json::to_writer(&mut out, &event)?;
                    writeln!(out)?;
                    out.flush()?;
                    Ok(())
                },
            )
            .await;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::DeclareClient { client_instance_id } => {
            use std::io::Write;
            anyhow::ensure!(
                !cli.relay_mobile,
                "Desktop declarations require a runtime connection"
            );
            return ruca_remote::peer_desktops::declare(
                runtime_offer()?,
                route(),
                client_instance_id,
                |reply| {
                    let mut out = io::stdout().lock();
                    serde_json::to_writer(&mut out, reply)?;
                    writeln!(out)?;
                    out.flush()?;
                    Ok(())
                },
            )
            .await;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::CodexHistoryUsage { consumer_id } => {
            anyhow::ensure!(
                !cli.relay_mobile,
                "History usage requires a runtime pairing"
            );
            let consumer = consumer_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let reply =
                ruca_remote::history_usage::read(runtime_offer()?, route(), &consumer).await?;
            serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
            println!();
            return Ok(reply["ok"] == true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::ChatUpload {
            chat,
            input,
            sha256,
        } => {
            anyhow::ensure!(
                !cli.relay_mobile,
                "Uploading an attachment requires a runtime pairing"
            );
            let reply = ruca_remote::upload::attach(
                runtime_offer()?,
                route(),
                chat,
                &input,
                sha256.as_deref(),
            )
            .await?;
            serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
            println!();
            return Ok(true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::UploadFolder {
            worktree,
            path,
            input,
            stop_after,
        } => {
            anyhow::ensure!(
                !cli.relay_mobile,
                "Folder uploads require a runtime pairing"
            );
            #[cfg(unix)]
            let stdin_file = {
                use std::os::fd::AsFd;
                pairing_stdin
                    .then(|| io::stdin().as_fd().try_clone_to_owned().map(File::from))
                    .transpose()?
            };
            #[cfg(windows)]
            let stdin_file = {
                use std::os::windows::io::AsHandle;
                pairing_stdin
                    .then(|| io::stdin().as_handle().try_clone_to_owned().map(File::from))
                    .transpose()?
            };
            let protected = (!pairing_stdin).then_some(cli.pairing_file.as_path());
            let reply = ruca_remote::upload::folder::run(
                runtime_offer()?,
                route(),
                ruca_remote::upload::folder::Selection {
                    worktree,
                    path,
                    input,
                    stop_after,
                },
                protected.as_slice(),
                stdin_file.as_ref(),
            )
            .await?;
            serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
            println!();
            return Ok(reply["ok"] == true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::UploadFile {
            worktree,
            path,
            input,
            sha256,
            resumable,
            stage_bytes,
            replace_sha256,
            allow_missing,
        } => {
            anyhow::ensure!(
                !cli.relay_mobile,
                "Uploading a file requires a runtime pairing"
            );
            let reply = if resumable {
                ruca_remote::upload::resume::submit(
                    runtime_offer()?,
                    route(),
                    &worktree,
                    &path,
                    &input,
                    ruca_remote::upload::resume::Options {
                        expected: sha256.as_deref(),
                        stage_bytes,
                        replace_sha256: replace_sha256.as_deref(),
                        allow_missing,
                    },
                )
                .await?
            } else {
                ruca_remote::upload::create(
                    runtime_offer()?,
                    route(),
                    &worktree,
                    &path,
                    &input,
                    sha256.as_deref(),
                )
                .await?
            };
            serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
            println!();
            return Ok(true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::FileWatch { worktree, batches } => {
            use std::io::Write;
            anyhow::ensure!(!cli.relay_mobile, "File watches require a runtime pairing");
            let mut out = io::stdout().lock();
            ruca_remote::file_watch::follow(
                runtime_offer()?,
                route(),
                &worktree,
                batches,
                |event| {
                    writeln!(out, "{event}")?;
                    out.flush()?;
                    Ok(())
                },
            )
            .await?;
            return Ok(true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::JiraStream {
            resource,
            site,
            key,
            start,
            limit,
        } => {
            use ruca_remote::jira_stream::{self, Read};
            use std::io::Write;
            anyhow::ensure!(!cli.relay_mobile, "Jira reads require runtime pairing");
            let kind = if resource == "comments" {
                Read::Comments {
                    start: start.unwrap_or(0),
                    limit: limit.unwrap_or(50),
                }
            } else {
                anyhow::ensure!(
                    start.is_none() && limit.is_none(),
                    "Only comments have pagination"
                );
                Read::Issue
            };
            let mut out = io::stdout().lock();
            jira_stream::read(runtime_offer()?, route(), &site, &key, kind, |event| {
                writeln!(out, "{event}")?;
                out.flush()?;
                Ok(())
            })
            .await?;
            return Ok(true);
        }
        Action::Artifact(options) => options.request(pairing_stdin)?,
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::WslList
        | Action::WslPrepare { .. }
        | Action::SshPrepare { .. }
        | Action::SshTest
        | Action::SshAttach { .. }
        | Action::SshEnroll { .. } => unreachable!(),
        #[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
        Action::WslStdio { .. } => unreachable!(),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::Browser(options) => {
            use std::io::Write;
            anyhow::ensure!(
                !cli.relay_mobile,
                "Browser review requires a runtime pairing"
            );
            let mut output = io::stdout().lock();
            // Process-wide Ctrl+C handling belongs to this CLI, never to the desktop.
            tokio::select! {
                result = ruca_remote::browser::review(runtime_offer()?, route(), options, |event| {
                    writeln!(output, "{event}")?;
                    output.flush()?;
                    Ok(())
                }) => result?,
                signal = tokio::signal::ctrl_c() => {
                    signal?;
                    anyhow::bail!("Disconnected from browser review.")
                }
            }
            return Ok(true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::Watch(options) => {
            use std::io::Write;
            anyhow::ensure!(!cli.relay_mobile, "Observations require a runtime pairing");
            let mut output = io::stdout().lock();
            ruca_remote::watch::follow(runtime_offer()?, route(), options, |event| {
                writeln!(output, "{event}")?;
                output.flush()?;
                Ok(())
            })
            .await?;
            return Ok(true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::TerminalMultiplex { terminals } => {
            use std::io::Write;
            anyhow::ensure!(
                !cli.relay_mobile,
                "Terminal streams require a runtime pairing"
            );
            let mut output = io::stdout().lock();
            ruca_remote::terminal_mux::follow(runtime_offer()?, route(), &terminals, |event| {
                writeln!(output, "{event}")?;
                output.flush()?;
                Ok(())
            })
            .await?;
            return Ok(true);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::TerminalFollow {
            terminal,
            reconnect,
            after_byte,
        } => {
            use ruca_remote::terminal_follow::follow_from;
            use std::io::Write;
            anyhow::ensure!(
                !cli.relay_mobile,
                "Terminal output requires a runtime pairing"
            );
            let mut output = io::stdout().lock();
            follow_from(
                runtime_offer()?,
                route(),
                terminal,
                reconnect,
                after_byte,
                |event| {
                    writeln!(output, "{event}")?;
                    output.flush()?;
                    Ok(())
                },
            )
            .await?;
            return Ok(true);
        }
        Action::Status => Query::Status.into(),
        Action::Repositories => Query::Repositories.into(),
        Action::CleanupRun {
            request_id,
            unsaved,
        } => RuntimeRequest::CleanupRun {
            request_id,
            unsaved,
        },
        Action::CleanupReport => RuntimeRequest::CleanupReport,
        Action::CleanupScan(s) => RuntimeRequest::CleanupScan(s.params()),
        Action::CleanupCached => RuntimeRequest::CleanupCached,
        Action::CleanupChatHistoryUsage => RuntimeRequest::CleanupChatHistoryUsage,
        Action::CleanupOldChats => RuntimeRequest::CleanupOldChats,
        Action::RestartImpact => RuntimeRequest::RestartImpact,
        Action::McpServers { command } => {
            RuntimeRequest::McpServers(command.into_request(pairing_stdin)?)
        }
        Action::TaskFolderStatus(request) => RuntimeRequest::TaskFolderStatus(request),
        Action::TaskFolderMemberDiff(request) => RuntimeRequest::TaskFolderMemberDiff(request),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::CleanupScanStream { scan, scan_id } => {
            use std::io::Write;
            anyhow::ensure!(!cli.relay_mobile, "Cleanup scans require a runtime pairing");
            let mut output = io::stdout().lock();
            ruca_remote::cleanup::stream(runtime_offer()?, route(), scan, scan_id, |event| {
                writeln!(output, "{event}")?;
                output.flush()?;
                Ok(())
            })
            .await?;
            return Ok(true);
        }
        Action::CleanupPreview(p) => RuntimeRequest::CleanupPreview {
            params: p.params()?,
            unsaved: p.unsaved,
        },
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::Quick { repo, command } => RuntimeRequest::Quick {
            repo,
            mutation: command.mutation(),
        },
        Action::AgentSettings { change } => RuntimeRequest::AgentSettings(change),
        Action::Usage(query) => RuntimeRequest::Usage(query),
        Action::WorkspaceSpace { command } => match command {
            ruca_remote::workspace_space::Cli::Unary(request) => {
                RuntimeRequest::WorkspaceSpace(request)
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            ruca_remote::workspace_space::Cli::Stream { scan_id } => {
                use std::io::Write;
                anyhow::ensure!(
                    !cli.relay_mobile,
                    "Workspace storage analysis requires a runtime pairing"
                );
                let mut output = io::stdout().lock();
                ruca_remote::workspace_space::stream(runtime_offer()?, route(), scan_id, |event| {
                    writeln!(output, "{event}")?;
                    output.flush()?;
                    Ok(())
                })
                .await?;
                return Ok(true);
            }
        },
        Action::WorktreePs {
            limit,
            snapshot,
            after_snapshot_id,
            accept_row_delta,
            include_agent_wait,
        } => RuntimeRequest::WorktreePs {
            limit,
            snapshot,
            after: after_snapshot_id,
            delta: accept_row_delta,
            include_agent_wait,
        },
        Action::Worktrees => Query::Worktrees.into(),
        Action::Activity => Query::Activity.into(),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::FolderUpdate(args) => RuntimeRequest::FolderUpdate(args.request()),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::FolderCreate(args) => RuntimeRequest::FolderCreate(args.request()?),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::FolderDelete(args) => RuntimeRequest::FolderDelete(args.request()),
        Action::FolderWorkspaces => RuntimeRequest::FolderWorkspaces,
        Action::FolderShow {
            folder_workspace_id,
        } => RuntimeRequest::FolderShow(folder_workspace_id),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::FolderPathStatus(args) => RuntimeRequest::FolderPathStatus(args.selector()),
        Action::Projects => RuntimeRequest::Projects,
        Action::ProjectSetups => RuntimeRequest::ProjectSetups,
        Action::GitCheckout { worktree, branch } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Checkout { branch },
        },
        Action::GitCherryPick(args) => args.request(false),
        Action::GitRevert(args) => args.request(true),
        Action::LocalBaseSync(request) => RuntimeRequest::LocalBaseSync(request),
        Action::GitCompleteMerge { worktree } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::CompleteMerge,
        },
        Action::GitSequencerContinue {
            worktree,
            operation,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::SequencerContinue { operation },
        },
        Action::GitAbortMerge {
            worktree,
            expected_run_identity: expected_run,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::AbortMerge { expected_run },
        },
        Action::GitAbortRebase {
            worktree,
            expected_run_identity: expected_run,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::AbortRebase { expected_run },
        },
        Action::GitSequencerAbort {
            worktree,
            operation,
            expected_run_identity: expected_run,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::SequencerAbort {
                operation,
                expected_run,
            },
        },
        Action::GitContinueRebase {
            worktree,
            stop: Some(stop),
            ..
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::ContinueRebase {
                head: stop.head,
                step: stop.step,
                incarnation: stop.incarnation,
            },
        },
        Action::GitContinueRebase { worktree, .. } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::InspectRebase,
        },
        Action::GitFastForward(args) => args.request(false),
        Action::GitPull(args) => args.request(true),
        Action::GitSwitchBranch { worktree, name } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::SwitchBranch { name },
        },
        Action::GitCreateBranch {
            worktree,
            name,
            start,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::CreateBranch { name, start },
        },
        Action::GitCommit { worktree, message } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Commit { message },
        },
        Action::GitResolveConflict {
            worktree,
            path,
            resolution,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::ResolveConflict { path, resolution },
        },
        Action::GitStage {
            worktree,
            paths,
            scope,
        } => RuntimeRequest::Git {
            worktree,
            operation: match scope {
                Some(scope) => GitOperation::StageScope { scope },
                None => GitOperation::Stage { paths },
            },
        },
        Action::GitDiscard { worktree, paths } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Discard { paths },
        },
        Action::GitUnstage { worktree, paths } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Unstage { paths },
        },
        Action::GitMutationInFlight { worktree } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::MutationInFlight,
        },
        Action::GitAtRiskLocalFiles { worktree } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::AtRiskLocalFiles,
        },
        Action::GitSubmoduleStatus {
            worktree,
            path,
            area,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::SubmoduleStatus { path, area },
        },
        Action::GitConflictOperation { worktree } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::ConflictOperation,
        },
        Action::GitFetch { worktree, branch } => RuntimeRequest::GitFetch { worktree, branch },
        Action::WorktreePrefetch { repo, branch } => {
            RuntimeRequest::WorktreePrefetch { repo, branch }
        }
        Action::WorktreeReviewBase { repo, pr, mr } => RuntimeRequest::ReviewBase {
            repo,
            number: pr.or(mr).expect("Clap requires a PR or MR number"),
            gitlab: mr.is_some(),
        },
        Action::GitDraftModels { worktree } => RuntimeRequest::GitDraftModels { worktree },
        Action::GitDraft {
            worktree,
            review_base,
            stream,
            generation_id,
        } => {
            let generation_id = generation_id.unwrap_or_else(uuid::Uuid::new_v4);
            eprintln!("{}", serde_json::json!({"generationId":generation_id}));
            RuntimeRequest::GitDraft {
                worktree,
                base: review_base,
                stream,
                generation_id,
            }
        }
        Action::GitCancelDraft {
            worktree,
            review,
            generation_id,
        } => RuntimeRequest::GitCancelDraft {
            worktree,
            review,
            generation_id,
        },
        Action::GitStatus {
            worktree,
            ignored,
            line_stats,
            reuse_line_stats,
            branch_line_total_merge_base,
            bypass_effective_upstream_negative_cache,
            admission_tier,
        } => RuntimeRequest::Git {
            worktree,
            operation: if line_stats
                || reuse_line_stats
                || branch_line_total_merge_base.is_some()
                || bypass_effective_upstream_negative_cache
                || admission_tier.is_some()
            {
                GitOperation::StatusWithOptions {
                    ignored,
                    line_stats: line_stats
                        || reuse_line_stats
                        || branch_line_total_merge_base.is_some(),
                    reuse: reuse_line_stats,
                    base: branch_line_total_merge_base,
                    bypass: bypass_effective_upstream_negative_cache,
                    tier: admission_tier,
                }
            } else {
                GitOperation::Status { ignored }
            },
        },
        Action::GitUpstreamStatus {
            worktree,
            push_remote,
            push_branch,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::UpstreamStatus {
                push_target: push_remote.zip(push_branch),
            },
        },
        Action::GitCheckIgnored { worktree, paths } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::CheckIgnored { paths },
        },
        Action::GitRemoteFileUrl {
            worktree,
            path,
            line,
            end_line,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::RemoteFileUrl {
                path,
                line,
                end: end_line,
            },
        },
        Action::GitRemoteCommitUrl { worktree, sha } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::RemoteCommitUrl { sha },
        },
        Action::GitRefs { worktree, query } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Refs { query },
        },
        Action::GitBranchCompare {
            worktree,
            base_ref,
            admission_tier,
        } => RuntimeRequest::Git {
            worktree,
            operation: match admission_tier {
                Some(tier) => GitOperation::BranchCompareWithTier { base_ref, tier },
                None => GitOperation::BranchCompare { base_ref },
            },
        },
        Action::GitCommitCompare { worktree, commit } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::CommitCompare { commit },
        },
        Action::GitBranches { worktree } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Branches,
        },
        Action::GitHistory {
            worktree,
            limit,
            skip,
            refs,
            all,
            token,
            base_ref,
            branch_only,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::HistoryWithBase {
                limit,
                skip,
                refs,
                all,
                token,
                base_ref,
                branch_only,
            },
        },
        Action::GitDiff {
            worktree,
            path,
            staged,
            compare_against_head,
            old_path,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Diff {
                path,
                staged,
                compare_against_head,
                old_path,
            },
        },
        Action::GitBranchDiff {
            worktree,
            merge_base,
            head,
            path,
            old_path,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::BranchDiff {
                merge_base,
                head,
                path,
                old_path,
            },
        },
        Action::GitCommitDiff {
            worktree,
            commit,
            parent,
            path,
            old_path,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::CommitDiff {
                commit,
                parent,
                path,
                old_path,
            },
        },
        Action::GitBlame {
            worktree,
            path,
            known_head,
        } => RuntimeRequest::Git {
            worktree,
            operation: GitOperation::Blame { path, known_head },
        },
        Action::References { worktree } => RuntimeRequest::References { worktree },
        Action::FindReferences {
            query,
            repo,
            worktree,
            include_archived,
            limit,
        } => RuntimeRequest::FindReferences {
            query,
            repo,
            worktree,
            archived: include_archived,
            limit,
        },
        Action::ChatAttachmentPreview { path } => RuntimeRequest::ChatAttachmentPreview { path },
        Action::ChatAttachmentRange {
            path,
            offset,
            length,
            snapshot,
        } => RuntimeRequest::ChatAttachmentRange {
            path,
            offset,
            length,
            snapshot,
        },
        Action::ServerIntroduceChat {
            bot,
            peer: environment,
            root_session,
        } => RuntimeRequest::IntroduceChat {
            bot,
            environment,
            root: root_session,
        },
        Action::ServerAllowances { bot } => RuntimeRequest::ServerAllowances { bot },
        Action::ServerAllow {
            bot,
            peer: environment,
        } => RuntimeRequest::ServerAllow { bot, environment },
        Action::ServerDisallow { bot, server_key } => {
            RuntimeRequest::ServerDisallow { bot, server_key }
        }
        Action::ServerAsks { bot } => RuntimeRequest::ServerAsks { bot },
        Action::ServerAskDecide { message, decision } => {
            RuntimeRequest::ServerAskDecide { message, decision }
        }
        Action::AutomaticWorkStatus => RuntimeRequest::AutomaticWorkStatus,
        Action::AutomaticWorkResume => RuntimeRequest::AutomaticWorkResume,
        Action::ProbePortPage {
            host,
            port,
            protocol,
        } => RuntimeRequest::ProbePortPage {
            host,
            port,
            protocol,
        },
        Action::WorkspacePorts { repo } => RuntimeRequest::WorkspacePorts { repo },
        Action::WorkspacePortStop { repo, pid, port } => {
            RuntimeRequest::WorkspacePortStop { repo, pid, port }
        }
        Action::WorkspaceHostPortStop {
            worktree,
            execution_host_id,
            pid,
            port,
        } => RuntimeRequest::WorkspaceHostPortStop {
            worktree,
            execution_host_id,
            pid,
            port,
        },
        Action::WorkspaceHostPorts { worktree } => RuntimeRequest::WorkspaceHostPorts { worktree },
        Action::Stats => RuntimeRequest::ActivityStats,
        Action::HostMemory => RuntimeRequest::HostMemory,
        Action::DeclareAccount {
            client_instance_id,
            account_id,
            name,
            computer,
            clear: _,
        } => {
            let mut body = serde_json::json!({"account":null});
            if let Some(id) = account_id {
                let mut account = serde_json::json!({"id":id,"name":name.unwrap_or_default()});
                if let Some(computer) = computer {
                    account["computer"] = computer.into();
                }
                body["account"] = account;
            }
            if let Some(id) = client_instance_id {
                body["clientInstanceId"] = id.into();
            }
            RuntimeRequest::DeclareAccount(body)
        }
        Action::PeerDesktops { client_instance_id } => RuntimeRequest::PeerDesktops {
            id: client_instance_id,
        },
        Action::HostPlatform => RuntimeRequest::HostPlatform,
        Action::SearchSessions {
            query,
            agent,
            path,
            workspace,
            project,
            sort,
            since,
            limit,
            cursor,
        } => {
            let mut p = serde_json::json!({"query":query,"limit":limit,"filters":{"agents":agent,"scopePaths":path,"sort":sort}});
            if let Some(value) = since {
                p["filters"]["since"] = value.into();
            }
            if let Some(value) = workspace {
                p["within"] = serde_json::json!({"kind":"workspace","worktreeId":value});
            }
            if let Some(value) = project {
                p["within"] = serde_json::json!({"kind":"project","projectKey":value});
            }
            if let Some(value) = cursor {
                p["cursor"] = value.into();
            }
            RuntimeRequest::SearchSessions(p)
        }
        Action::SessionSearchStatus { enable, disable } => {
            if enable || disable {
                RuntimeRequest::SetSessionSearchEnabled(enable)
            } else {
                RuntimeRequest::SessionSearchStatus
            }
        }
        Action::SessionResume {
            file_path,
            agent,
            session_id,
        } => RuntimeRequest::SessionResume {
            file_path,
            agent,
            session_id,
        },
        Action::SessionRemoveImport {
            file_path,
            agent,
            session_id,
            version,
        } => RuntimeRequest::RemoveImport {
            file_path,
            agent,
            session_id,
            version,
        },
        Action::SessionHandoff {
            file_path,
            agent,
            session_id,
            prompts,
        } => {
            let mut params = serde_json::json!({"agent":agent,"filePath":file_path});
            if let Some(id) = session_id {
                params["sessionId"] = id.into();
            }
            if prompts {
                params["title"] = "".into();
                params["cwd"] = serde_json::Value::Null;
                params["previewMessages"] = serde_json::json!([]);
            }
            RuntimeRequest::SessionHandoff { params, prompts }
        }
        Action::HistorySessions {
            limit,
            unlimited,
            path,
            scope_only,
            after_fingerprint,
            force,
        } => RuntimeRequest::ListSessions(
            serde_json::json!({"limit":limit,"unlimited":unlimited,"scopePaths":path,
                "scopeOnly":scope_only,"afterFingerprint":after_fingerprint,"force":force}),
        ),
        Action::SessionTitles { agent, ids } => RuntimeRequest::SessionTitles { agent, ids },
        Action::BrowseServerDir { path } => RuntimeRequest::BrowseServerDir { path },
        Action::EnvironmentDoctor { path } => RuntimeRequest::EnvironmentDoctor { path },
        Action::RefreshAgents { scope } => RuntimeRequest::RefreshWorkspaceAgents {
            scope,
            report: true,
        },
        Action::HostAgents {
            refresh: true,
            scope,
        } => RuntimeRequest::RefreshWorkspaceAgents {
            scope,
            report: false,
        },
        Action::HostAgents {
            refresh: false,
            scope,
        } => RuntimeRequest::DetectWorkspaceAgents(scope),
        Action::ProjectLaunchContext { repo } => RuntimeRequest::ProjectLaunchContext { repo },
        Action::Preflight { force } => RuntimeRequest::Preflight { force },
        Action::AgentModels(request) => RuntimeRequest::AgentModels(request),
        Action::DetectReviewProvider { repo } => RuntimeRequest::DetectReviewProvider { repo },
        Action::GithubRepoIssueSource { repo, preference } => {
            RuntimeRequest::GithubRepoIssueSource { repo, preference }
        }
        Action::AutoName(request) => RuntimeRequest::AutoName(request),
        Action::GitlabDiagnoseAuth => RuntimeRequest::GitlabDiagnoseAuth,
        Action::InstalledAgents { scope } => RuntimeRequest::InstalledAgents {
            worktree_id: scope.worktree_id,
            repo_id: scope.repo_id,
            worktree_host_id: scope.worktree_host_id,
        },
        Action::HostPwshAvailable => RuntimeRequest::HostPwshAvailable,
        Action::HostGitBashAvailable => RuntimeRequest::HostGitBashAvailable,
        Action::HostWslAvailable => RuntimeRequest::HostWslAvailable,
        Action::HostWslDistros => RuntimeRequest::HostWslDistros,
        Action::SshTerminalCapabilities { target } => {
            RuntimeRequest::RemoteTerminalCapabilities { target }
        }
        Action::SshAgents { target } => RuntimeRequest::RemoteAgents { target },
        Action::WorktreeArchive { worktree } => RuntimeRequest::PhysicalArchive {
            worktree,
            restore: false,
        },
        Action::WorktreeRestore { worktree } => RuntimeRequest::PhysicalArchive {
            worktree,
            restore: true,
        },
        Action::WorktreeRm { worktree } => RuntimeRequest::RemoveGrantedWorktree(worktree),
        Action::WorktreeCreate {
            repo,
            name,
            base_branch: base,
            parent_worktree: parent,
            no_parent,
            context,
        } => RuntimeRequest::CreateGrantedWorktree {
            repo,
            name,
            base,
            parent,
            no_parent,
            context,
        },
        Action::WorktreeResolveCallerParent(context) => {
            RuntimeRequest::WorktreeResolveCallerParent(context)
        }
        Action::WorktreeSet(fields) => RuntimeRequest::WorktreeSet(fields),
        Action::WorktreeOrder { ids } => RuntimeRequest::WorktreeOrder(ids),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::Skills(request) => RuntimeRequest::Skills(Box::new(request)),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::ClipboardImage { path } => {
            let limit = ruca_transport::catalog::CLIPBOARD_MAX / 4 * 3;
            let meta = std::fs::symlink_metadata(&path)?;
            anyhow::ensure!(
                meta.is_file() && meta.len() > 0 && meta.len() <= limit as u64,
                "Select a regular image up to 18 MiB"
            );
            let mut bytes = Vec::new();
            File::open(path)?
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= limit, "Image grew beyond the upload limit");
            ruca_sessions::chat::attachments::temporary_image_suffix(&bytes)?;
            RuntimeRequest::ClipboardImage(bytes)
        }
        Action::ReleaseImage { path } => RuntimeRequest::ReleaseImage(path),
        Action::Agent { command } => RuntimeRequest::Agent(Box::new(command)),
        Action::Account(command) => RuntimeRequest::AgentAccounts(Box::new(command)),
        Action::ChatList => RuntimeRequest::ChatList,
        Action::ChatRecovery => RuntimeRequest::ChatRecovery,
        Action::ChatCreate { slot } => RuntimeRequest::ChatCreate(slot),
        Action::Chat(request) => RuntimeRequest::Chat(Box::new(request)),
        Action::Run(request) => RuntimeRequest::Run(Box::new(request)),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::RunMail(request) => RuntimeRequest::RunMail(Box::new(request)),
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::AgentActivity(request) => RuntimeRequest::AgentActivity(Box::new(request)),
        Action::Schedule { command } => RuntimeRequest::Schedule(Box::new(command)),
        Action::Google(command) => RuntimeRequest::Google(Box::new(command)),
        Action::ManagedRuntime(command) => RuntimeRequest::Managed(Box::new(command)),
        Action::Plugin(command) => RuntimeRequest::Plugin(Box::new(command)),
        Action::BotAdmin(command) => RuntimeRequest::BotAdmin(Box::new(command)),
        Action::BotTools(request) => RuntimeRequest::BotTools(Box::new(request)),
        Action::Bot { command } => RuntimeRequest::Bot(Box::new(command)),
        Action::Webhook { command } => RuntimeRequest::Webhook(command),
        Action::WorktreeLineageList => RuntimeRequest::WorktreeLineageList,
        Action::WorktreeRetiredNames { repo } => RuntimeRequest::RetiredWorktreeNames { repo },
        Action::WorktreeDetectedList { repo } => RuntimeRequest::DetectedWorktrees { repo },
        Action::WorktreePreviewNestedRemoval { worktree } => {
            RuntimeRequest::PreviewNestedRemoval { worktree }
        }
        Action::SshRemove { target } => RuntimeRequest::SshRemove { target },
        Action::SshAddTarget { target, address } => {
            anyhow::ensure!(
                ruca_remote::ssh::editable_fields(&address, &target).is_some(),
                "Expected a valid SSH address"
            );
            RuntimeRequest::SshAdd { target, address }
        }
        Action::SshUpdateAddress {
            target,
            address,
            label,
        } => {
            let label = label.unwrap_or_else(|| target.clone());
            anyhow::ensure!(
                ruca_remote::ssh::editable_fields(&address, &label).is_some(),
                "Expected a valid SSH address"
            );
            RuntimeRequest::SshUpdateAddress {
                target,
                address,
                label,
            }
        }
        Action::SshUpdateLabel {
            target,
            label,
            address,
        } => {
            anyhow::ensure!(
                ruca_remote::ssh::valid_alias(&address),
                "Expected a valid SSH address"
            );
            RuntimeRequest::SshUpdateLabel {
                target,
                address,
                label,
            }
        }
        Action::SshBrowseDir { target, path } => RuntimeRequest::SshBrowseDir { target, path },
        Action::SshState { target } => RuntimeRequest::SshState { target },
        Action::SshConnect { target } => RuntimeRequest::SshConnect { target },
        Action::SshTargets => RuntimeRequest::SshTargets,
        Action::SshTargetSummaries => RuntimeRequest::SshTargetSummaries,
        Action::SshRemovedTargetLabels => RuntimeRequest::SshRemovedTargetLabels,
        Action::DefaultCreateParent => RuntimeRequest::DefaultCreateParent,
        Action::GitAvailable => RuntimeRequest::GitAvailable,
        Action::RepoCheckCloneTarget {
            url,
            destination,
            folder_name,
        } => RuntimeRequest::RepoCheckCloneTarget {
            url,
            destination,
            folder_name,
        },
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::RepoClone {
            url,
            destination,
            folder_name,
            cancellable: true,
            operation_id,
        } => {
            use ruca_remote::repo_clone::{self, Options, Outcome};
            anyhow::ensure!(!cli.relay_mobile, "Cloning requires a runtime pairing");
            let options = Options {
                url,
                destination,
                folder_name,
                operation_id,
            };
            let outcome = repo_clone::run_with_signal(
                runtime_offer()?,
                route(),
                options,
                tokio::signal::ctrl_c(),
            )
            .await?;
            serde_json::to_writer(io::stdout().lock(), &outcome)?;
            println!();
            if matches!(outcome, Outcome::Unconfirmed) {
                eprintln!("Check the destination and private staging on the host before retrying.");
            }
            return Ok(matches!(outcome, Outcome::Cloned { .. }));
        }
        Action::RepoClone {
            url,
            destination,
            folder_name,
            ..
        } => RuntimeRequest::RepoClone {
            url,
            destination,
            folder_name,
        },
        Action::RepoCreate { parent, name, kind } => RuntimeRequest::RepoCreate {
            parent_path: parent,
            name,
            folder: kind == "folder",
        },
        Action::RepoHide { id } => RuntimeRequest::RepoHidden {
            repo: id,
            hidden: true,
        },
        Action::RepoUnhide { id } => RuntimeRequest::RepoHidden {
            repo: id,
            hidden: false,
        },
        Action::RepoReorder { ids } => RuntimeRequest::RepoReorder(ids),
        Action::RepoUnregister { id } => RuntimeRequest::RepoUnregister(id),
        Action::WorktreeActivate { worktree } => RuntimeRequest::WorktreeActivate(worktree),
        Action::RepoAdd {
            path,
            kind,
            display_name,
        } => RuntimeRequest::RepoAdd {
            path,
            folder: kind == "folder",
            display_name,
        },
        Action::RepoSetupScriptImports { repo } => {
            RuntimeRequest::RepoSetupScriptImports { selector: repo }
        }
        Action::RepoWriteIssueCommand { repo, input, .. } => {
            let content = match input {
                Some(path) => read_edit_text(&path, pairing_stdin, 64 * 1024)?,
                None => String::new(),
            };
            RuntimeRequest::RepoWriteIssueCommand {
                selector: repo,
                content,
            }
        }
        Action::RepoHooks { repo, source } => source.request(repo, false),
        Action::RepoHooksCheck { repo, source } => source.request(repo, true),
        Action::ProjectGroups => RuntimeRequest::ProjectGroups,
        Action::ProjectGroupMove {
            repo,
            group_id,
            order,
            ..
        } => {
            anyhow::ensure!(
                order.is_none_or(f64::is_finite),
                "Expected a finite project order"
            );
            RuntimeRequest::ProjectGroupMove {
                repo,
                group_id,
                order,
            }
        }
        Action::ProjectGroupCreate {
            name,
            parent_group_id,
            parent_path,
            created_from,
        } => RuntimeRequest::ProjectGroupCreate {
            name,
            parent_group_id,
            parent_path,
            created_from,
        },
        Action::ProjectGroupDelete { id } => RuntimeRequest::ProjectGroupDelete { id },
        Action::ProjectGroupScanNested { path } => RuntimeRequest::ProjectGroupScanNested { path },
        Action::ProjectGroupImportNested {
            parent_path,
            group_name,
            project_paths,
            mode,
        } => RuntimeRequest::ProjectGroupImportNested {
            parent_path,
            group_name,
            project_paths,
            mode,
        },
        Action::ProjectGroupHooks { id, background } => {
            RuntimeRequest::ProjectGroupHooks { id, background }
        }
        Action::ProjectGroupUpdate { id, updates } => RuntimeRequest::ProjectGroupUpdate {
            id,
            updates: serde_json::from_str(&updates)?,
        },
        Action::ProjectGroupUpdateMany { mutations } => RuntimeRequest::ProjectGroupUpdateMany {
            mutations: serde_json::from_str(&mutations)?,
        },
        Action::RepoIssueCommand { repo } => RuntimeRequest::RepoIssueCommand { selector: repo },
        Action::RepoSetBaseRef { repo, name } => RuntimeRequest::RepoSetBaseRef {
            selector: repo,
            name,
        },
        Action::GithubLabels(GithubRepository { owner, repo, host }) => {
            RuntimeRequest::GithubFieldOptions {
                owner,
                repo,
                host,
                seed_logins: None,
            }
        }
        Action::GithubAssignees {
            repository: GithubRepository { owner, repo, host },
            seed_logins,
        } => RuntimeRequest::GithubFieldOptions {
            owner,
            repo,
            host,
            seed_logins: Some(seed_logins),
        },
        Action::LinearSelectWorkspace { workspace } => {
            RuntimeRequest::LinearSelectWorkspace(workspace)
        }
        Action::LinearStatus => RuntimeRequest::LinearStatus,
        Action::LinearTestConnection { workspace } => {
            RuntimeRequest::LinearTestConnection(workspace)
        }
        Action::LinearViews(q) => RuntimeRequest::LinearViews(q),
        Action::JiraConnection { command } => RuntimeRequest::JiraConnection(command),
        Action::JiraProject {
            command,
            site,
            project,
        } => RuntimeRequest::JiraProject(command, site, project),
        Action::JiraSite { command, site } => RuntimeRequest::JiraSite(command, site),
        Action::JiraCreateIssue {
            site,
            project_id,
            issue_type_id,
            title,
            description,
            custom_fields,
            user_field,
        } => {
            let mut params = serde_json::json!({"siteId":site,"projectId":project_id,"issueTypeId":issue_type_id,"title":title,"customFields":custom_fields,"userFieldKeys":user_field});
            if let Some(text) = description {
                params["description"] = text.into();
            }
            RuntimeRequest::JiraCreate(params)
        }
        Action::JiraUpdateIssue { site, key, updates } => {
            RuntimeRequest::JiraFields { site, key, updates }
        }
        Action::JiraAddComment { site, key, body } => {
            RuntimeRequest::JiraComment { site, key, body }
        }
        Action::JiraTasks(request) => RuntimeRequest::JiraTasks(Box::new(request)),
        Action::JiraIssue {
            resource,
            site,
            key,
        } => RuntimeRequest::JiraIssue(resource, site, key),
        Action::LinearChange(request) => RuntimeRequest::LinearChange(Box::new(request)),
        Action::LinearIssues(q) => RuntimeRequest::LinearIssues(q),
        Action::LinearProjects(q) => RuntimeRequest::LinearProjects(q),
        Action::LinearTeams {
            action,
            workspace,
            agent,
        } => RuntimeRequest::LinearTeams(action, workspace, agent),
        Action::RepoGithubLogin {
            repo, host, user, ..
        } => RuntimeRequest::RepoGithubLogin {
            repo,
            binding: host
                .zip(user)
                .map(|(host, user)| serde_json::json!({"host":host,"user":user})),
        },
        Action::GithubBindableAccounts {
            repo,
            refresh_capability,
        } => RuntimeRequest::GithubBindableAccounts {
            repo,
            refresh_capability,
        },
        Action::GithubValidateAccount { repo, host, user } => {
            RuntimeRequest::GithubValidateAccount { repo, host, user }
        }
        Action::GithubProjectsAccessible { host } => {
            RuntimeRequest::GithubProjectsAccessible { host }
        }
        Action::GithubProjectUpdateItemField { cell, value } => RuntimeRequest::GithubProjectCell {
            cell,
            value: Some(value),
        },
        Action::GithubProjectClearItemField(cell) => {
            RuntimeRequest::GithubProjectCell { cell, value: None }
        }
        Action::GithubProjectTable(p) => RuntimeRequest::GithubProjectTable(p),
        Action::GithubChange(request) => RuntimeRequest::GithubChange(Box::new(request)),
        Action::Github(request) => RuntimeRequest::Github(Box::new(request)),
        Action::GithubProjectViews(p) => RuntimeRequest::GithubProjectViews(p),
        Action::GithubProjectResolveRef(p) => RuntimeRequest::GithubProjectResolveRef(p),
        Action::GithubUpdateIssueType {
            owner,
            repo,
            host,
            number,
            type_id,
            clear,
        } => {
            anyhow::ensure!(
                clear || type_id.as_deref().is_some_and(|s| !s.is_empty()),
                "Use an issue type ID or --clear"
            );
            RuntimeRequest::GithubUpdateIssueType {
                owner,
                repo,
                host,
                number,
                type_id,
            }
        }
        Action::GithubIssueTypes { owner, repo, host } => {
            RuntimeRequest::GithubIssueTypes { owner, repo, host }
        }
        Action::HostedReviewForBranch(q) => RuntimeRequest::HostedReviewForBranch(q),
        Action::HostedReviewEligibility(q) => RuntimeRequest::HostedReviewEligibility(q),
        Action::HostedReviewCreate {
            repo,
            worktree,
            provider,
            base,
            head,
            title,
            body,
            body_file,
            draft,
            use_template,
        } => {
            let body = match body_file {
                Some(p) => Some(read_text_input(&p, pairing_stdin, 65536)?),
                None => body,
            };
            RuntimeRequest::HostedReviewCreate {
                repo,
                worktree,
                provider,
                base,
                head,
                title,
                body,
                draft,
                use_template,
            }
        }
        Action::HostedReviewCreateStacked {
            repo,
            worktree,
            provider,
            base,
            head,
            title,
            body,
            body_file,
            draft,
            use_template,
        } => {
            let body = match body_file {
                Some(p) => Some(read_text_input(&p, pairing_stdin, 65536)?),
                None => body,
            };
            RuntimeRequest::HostedReviewCreateStacked {
                repo,
                worktree,
                provider,
                base,
                head,
                title,
                body,
                draft,
                use_template,
            }
        }
        Action::GithubPrMergeQueue {
            repo,
            pr_number,
            head_sha,
            pr_repo,
        } => RuntimeRequest::GithubPrMergeQueue {
            selector: repo,
            number: pr_number,
            sha: head_sha,
            pr_repo: github_target(pr_repo.as_deref())?,
        },
        Action::GitlabListIssues {
            repo,
            state,
            page,
            limit,
            assignee,
        } => RuntimeRequest::GitlabListIssues {
            repo,
            state,
            page,
            limit,
            assignee,
        },
        Action::GitlabListMrs {
            repo,
            state,
            page,
            per_page,
            query,
            involvement,
        } => RuntimeRequest::GitlabListMrs {
            repo,
            state,
            page,
            per_page,
            query,
            involvement,
        },
        Action::GitlabListWorkItems {
            repo,
            state,
            page,
            per_page,
            query,
        } => RuntimeRequest::GitlabListWorkItems {
            repo,
            state,
            page,
            per_page,
            query,
        },
        Action::GitlabAddIssueComment(c) => {
            c.request(ruca_remote::GitlabCommentTarget::Issue, pairing_stdin)?
        }
        Action::GitlabAddMrComment(c) => c.request(
            ruca_remote::GitlabCommentTarget::MergeRequest,
            pairing_stdin,
        )?,
        Action::GitlabAddMrInlineComment {
            comment,
            file,
            old_file,
            line,
            base_sha,
            start_sha,
            head_sha,
        } => comment.request(
            |iid| {
                ruca_remote::GitlabCommentTarget::Inline(
                    iid,
                    ruca_remote::GitlabInlinePosition {
                        file,
                        old_file,
                        line,
                        base_sha,
                        start_sha,
                        head_sha,
                    },
                )
            },
            pairing_stdin,
        )?,
        Action::GitlabTodos {
            repo,
            done,
            page,
            limit,
        } => RuntimeRequest::GitlabTodos {
            repo,
            done,
            page,
            limit,
        },
        Action::GitlabJobTrace {
            repo,
            job_id,
            offset,
            log_excerpt,
        } => RuntimeRequest::GitlabJobTrace {
            repo,
            job_id,
            offset,
            log_excerpt,
        },
        Action::GitlabRetryJob {
            repo,
            job_id,
            pipeline_id,
        } => RuntimeRequest::GitlabRetryJob {
            repo,
            job_id,
            pipeline_id,
        },
        Action::GitlabRateLimit { host, force } => RuntimeRequest::GitlabRateLimit { host, force },
        Action::GitlabListLabels { repo } => RuntimeRequest::GitlabListLabels(repo),
        Action::GitlabListAssignableUsers { repo } => {
            RuntimeRequest::GitlabListAssignableUsers(repo)
        }
        Action::GitlabCreateIssue {
            repo,
            title,
            body,
            body_file,
            request_id,
        } => {
            let body = if let Some(path) = body_file {
                read_edit_text(&path, pairing_stdin, 64 * 1024)?
            } else {
                body.unwrap_or_default()
            };
            anyhow::ensure!(
                body.len() <= 64 * 1024,
                "Supply up to 64 KiB of issue description"
            );
            let id = request_id.unwrap_or_else(uuid::Uuid::new_v4);
            eprintln!("GitLab issue creation request ID: {id}");
            RuntimeRequest::GitlabCreateIssue {
                repo,
                title,
                body,
                id,
            }
        }
        Action::GitlabUpdateIssue {
            fields,
            number,
            state,
            add_assignee,
            remove_assignee,
        } => {
            let (repo, reference, mut updates) = fields.request(pairing_stdin)?;
            if let Some(state) = state {
                updates["state"] = state.into();
            }
            updates["addAssignees"] = serde_json::json!(add_assignee);
            updates["removeAssignees"] = serde_json::json!(remove_assignee);
            RuntimeRequest::GitlabUpdateIssue {
                repo,
                reference,
                number,
                updates,
            }
        }
        Action::GitlabUpdateMr {
            fields,
            iid,
            ready_for_review,
        } => {
            let (repo, reference, mut updates) = fields.request(pairing_stdin)?;
            if ready_for_review {
                updates["readyForReview"] = true.into();
            }
            RuntimeRequest::GitlabUpdateMr {
                repo,
                reference,
                iid,
                updates,
            }
        }
        Action::GitlabMergeMr {
            repo,
            host,
            path,
            iid,
            method,
            expected_head,
        } => RuntimeRequest::GitlabMergeMr {
            repo,
            reference: host
                .zip(path)
                .map(|(host, path)| serde_json::json!({"host":host,"path":path})),
            iid,
            squash: method == "squash",
            expected: expected_head,
        },
        Action::GitlabUpdateMrState {
            repo,
            host,
            path,
            iid,
            state,
        } => RuntimeRequest::GitlabUpdateMrState {
            repo,
            reference: host
                .zip(path)
                .map(|(host, path)| serde_json::json!({"host":host,"path":path})),
            iid,
            closed: state == "closed",
        },
        Action::GitlabUpdateMrReviewers {
            repo,
            host,
            path,
            iid,
            reviewer,
            ..
        } => RuntimeRequest::GitlabUpdateMrReviewers {
            repo,
            reference: host
                .zip(path)
                .map(|(host, path)| serde_json::json!({"host":host,"path":path})),
            iid,
            reviewer_ids: reviewer,
        },
        Action::GitlabResolveMrDiscussion {
            repo,
            host,
            path,
            iid,
            discussion_id,
            resolved,
        } => RuntimeRequest::GitlabResolveMrDiscussion {
            repo,
            reference: host
                .zip(path)
                .map(|(host, path)| serde_json::json!({"host":host,"path":path})),
            iid,
            discussion_id,
            resolved,
        },
        Action::GitlabWorkItemDetails {
            repo,
            host,
            path,
            kind,
            iid,
            skip_review_details,
            mark_viewer_comments,
        } => RuntimeRequest::GitlabWorkItemDetails {
            repo,
            reference: host
                .zip(path)
                .map(|(host, path)| serde_json::json!({"host":host,"path":path})),
            kind,
            iid,
            include: !skip_review_details,
            viewer: mark_viewer_comments,
        },
        Action::GitlabWorkItemByPath {
            repo,
            host,
            path,
            kind,
            iid,
        } => RuntimeRequest::GitlabWorkItemByPath {
            repo,
            host,
            path,
            kind,
            iid,
        },
        Action::GithubPrChecks {
            repo,
            pr_number,
            head_sha,
            pr_repo,
            no_cache,
            user_refresh,
            reason,
        } => RuntimeRequest::GithubPrChecks {
            selector: repo,
            number: pr_number,
            sha: head_sha,
            pr_repo: github_target(pr_repo.as_deref())?,
            no_cache,
            user_refresh,
            reason,
        },
        Action::GithubPrCheckDetails {
            repo,
            check_run,
            workflow_run,
            check_name,
            url,
            pr_repo,
        } => {
            let target = github_target(pr_repo.as_deref())?;
            RuntimeRequest::GithubPrCheckDetails {
                selector: repo,
                check_run,
                workflow_run,
                check_name,
                url,
                pr_repo: target,
            }
        }
        Action::RepoSearchRefs {
            repo,
            query,
            limit,
            namespace,
        } => RuntimeRequest::RepoSearchRefs {
            selector: repo,
            query,
            limit,
            remote: namespace.is_some(),
        },
        Action::RepoBaseRefDefault { repo } => {
            RuntimeRequest::RepoBaseRefDefault { selector: repo }
        }
        Action::RepoSaveSparsePreset {
            repo,
            id,
            name,
            directories,
        } => RuntimeRequest::RepoSaveSparsePreset {
            selector: repo,
            id,
            name,
            directories,
        },
        Action::RepoRemoveSparsePreset { repo, id } => {
            RuntimeRequest::RepoRemoveSparsePreset { selector: repo, id }
        }
        Action::RepoSparsePresets { repo } => RuntimeRequest::RepoSparsePresets { selector: repo },
        Action::Repository { selector } => RuntimeRequest::Repository { selector },
        Action::Worktree { selector } => RuntimeRequest::Worktree { selector },
        Action::Terminals {
            worktree,
            limit,
            preview,
        } => RuntimeRequest::Terminals {
            worktree,
            limit,
            preview,
        },
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::TerminalFileWrite {
            worktree,
            terminal,
            path,
            expected_sha256,
            input,
        } => RuntimeRequest::TerminalFileWrite {
            worktree,
            terminal,
            path,
            expected_sha256,
            content: read_edit_text(&input, pairing_stdin, 128 * 1024)?,
        },
        Action::TerminalFile {
            worktree,
            terminal,
            path,
            view,
            offset,
            length,
        } => RuntimeRequest::TerminalFile {
            worktree,
            terminal,
            path,
            view,
            offset,
            length,
        },
        Action::TerminalResolveActive {
            worktree,
            require_unambiguous,
        } => RuntimeRequest::TerminalResolveActive {
            worktree,
            require_unambiguous,
        },
        Action::TerminalRestore { worktree, source } => {
            RuntimeRequest::TerminalRestore { worktree, source }
        }
        Action::TerminalCreate {
            worktree,
            request_id,
        } => RuntimeRequest::TerminalCreate {
            worktree,
            mutation_id: request_id,
        },
        Action::TerminalRecovery { worktree, terminal } => {
            RuntimeRequest::TerminalRecovery { worktree, terminal }
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        Action::TerminalRecoverPane {
            worktree_id,
            terminal,
            follow,
            after_byte,
        } => {
            anyhow::ensure!(
                !cli.relay_mobile,
                "Pane recovery requires a runtime pairing"
            );
            if follow {
                use std::io::Write;
                let mut output = io::stdout().lock();
                ruca_remote::terminal_follow::recover_from(
                    runtime_offer()?,
                    route(),
                    &worktree_id,
                    terminal,
                    after_byte,
                    |event| {
                        writeln!(output, "{event}")?;
                        output.flush()?;
                        Ok(())
                    },
                )
                .await?;
                return Ok(true);
            }
            RuntimeRequest::TerminalRecoverPane {
                worktree_id,
                terminal,
            }
        }
        Action::WorktreeSleep {
            worktree,
            approval,
            cancel,
            mark_chats_asleep,
        } => {
            use ruca_remote::SleepAction;
            let action = match approval {
                None => SleepAction::Preview,
                Some(id) if cancel => SleepAction::Cancel(id),
                Some(id) => SleepAction::Apply(id),
            };
            RuntimeRequest::WorktreeSleep {
                worktree,
                action,
                mark_chats_asleep,
            }
        }
        Action::TerminalStop { worktree, approval } => {
            RuntimeRequest::TerminalStop { worktree, approval }
        }
        Action::TerminalStopExact {
            worktree,
            terminal,
            target_only,
        } => RuntimeRequest::TerminalStopExact {
            worktree,
            terminal,
            target_only,
        },
        Action::TerminalResolveIdentity { terminal } => {
            RuntimeRequest::TerminalResolveIdentity { terminal }
        }
        Action::TerminalInspectProcess {
            terminal,
            scan_children,
        } => RuntimeRequest::TerminalInspectProcess {
            terminal,
            scan_children,
        },
        Action::TerminalAgentStatus { terminal } => RuntimeRequest::TerminalAgentStatus(terminal),
        Action::TerminalWait {
            terminal,
            timeout_ms,
        } => RuntimeRequest::TerminalWait {
            terminal,
            timeout_ms,
        },
        Action::TerminalLimit => RuntimeRequest::TerminalLimit,
        Action::TerminalSetLimit {
            max_terminals,
            daemon_nonce,
        } => RuntimeRequest::TerminalSetLimit {
            max_terminals,
            daemon_nonce,
        },
        Action::TerminalScrollback {
            worktree,
            reference,
        } => RuntimeRequest::TerminalScrollback {
            worktree,
            reference,
        },
        Action::TerminalResetInputModes {
            terminal,
            request_id,
        } => RuntimeRequest::TerminalControl {
            terminal: terminal.to_string(),
            request_id,
            action: TerminalControl::ResetInputModes,
        },
        Action::TerminalShow { terminal } => RuntimeRequest::TerminalShow { terminal },
        Action::TerminalRead {
            terminal,
            cursor,
            limit,
            screen,
        } => RuntimeRequest::TerminalRead {
            terminal,
            cursor,
            limit,
            screen,
        },
        Action::TerminalSend {
            terminal,
            text,
            enter,
            interrupt,
            request_id,
        } => {
            let len = text.as_deref().unwrap_or_default().len()
                + usize::from(enter)
                + usize::from(interrupt);
            anyhow::ensure!(
                (1..=128 * 1024).contains(&len),
                "Supply terminal input between 1 byte and 128 KiB"
            );
            RuntimeRequest::TerminalControl {
                terminal,
                action: TerminalControl::Send {
                    text,
                    enter,
                    interrupt,
                },
                request_id,
            }
        }
        Action::TerminalResize {
            terminal,
            rows,
            cols,
            client_id,
            guarded,
            owner,
            request_id,
            ..
        } => {
            let action = if guarded {
                anyhow::ensure!(
                    request_id.is_none() || owner.is_some(),
                    "Supply --owner with --request-id to retry a guarded resize"
                );
                let (rows, cols) = rows.zip(cols).context("Supply both --rows and --cols")?;
                TerminalControl::GuardedFit {
                    owner: owner.unwrap_or_else(uuid::Uuid::new_v4),
                    rows,
                    cols,
                }
            } else {
                TerminalControl::Resize {
                    client: client_id,
                    size: rows.zip(cols),
                }
            };
            RuntimeRequest::TerminalControl {
                terminal,
                action,
                request_id,
            }
        }
        Action::TerminalRestoreFit {
            terminal,
            owner,
            generation,
            request_id,
        } => RuntimeRequest::TerminalControl {
            terminal,
            action: TerminalControl::RestoreFit { owner, generation },
            request_id,
        },
        Action::ReadDir {
            worktree,
            path,
            limit,
            after_name,
            after_directory,
            follow_symlinks,
            through_links,
        } => {
            let after = after_name.map(|name| (name, after_directory));
            let operation = if through_links {
                FileOperation::ReadDirThroughLinks {
                    limit,
                    after,
                    classify: follow_symlinks,
                }
            } else if follow_symlinks {
                FileOperation::ReadDirWithLinkTypes { limit, after }
            } else {
                FileOperation::ReadDir { limit, after }
            };
            RuntimeRequest::File {
                operation,
                worktree,
                relative_path: path,
            }
        }
        Action::ReadChunk {
            worktree,
            path,
            offset,
            length,
        } => RuntimeRequest::File {
            operation: FileOperation::ReadChunk { offset, length },
            worktree,
            relative_path: path,
        },
        Action::ReadPreview { worktree, path } => RuntimeRequest::File {
            operation: FileOperation::ReadPreview,
            worktree,
            relative_path: path,
        },
        Action::ReadChatImage { worktree, path } => RuntimeRequest::File {
            operation: FileOperation::ReadChatImage,
            worktree,
            relative_path: path,
        },
        Action::ReadDocPreview(document) => document.request(None),
        Action::ReadDocPreviewChunk {
            document,
            offset,
            length,
            media,
        } => document.request(Some((offset, length, media))),
        Action::SearchFiles {
            worktree,
            query,
            case_sensitive,
            whole_word,
            regex,
            include,
            exclude,
            max_results,
        } => RuntimeRequest::File {
            worktree,
            relative_path: String::new(),
            operation: FileOperation::Search(ruca_remote::FileSearch {
                query,
                case_sensitive,
                whole_word,
                use_regex: regex,
                include_pattern: include,
                exclude_pattern: exclude,
                max_results,
            }),
        },
        Action::SearchPaths {
            worktree,
            query,
            limit,
            quick_open,
            include_ignored,
            exclude,
        } => RuntimeRequest::File {
            worktree,
            relative_path: String::new(),
            operation: FileOperation::SearchPaths {
                query,
                limit,
                quick_open,
                include_ignored,
                exclude,
            },
        },
        Action::ListFiles { worktree } => RuntimeRequest::File {
            worktree,
            relative_path: String::new(),
            operation: FileOperation::List,
        },
        Action::ListAllFiles {
            worktree,
            max_results,
            include_ignored,
            exclude,
            candidate,
        } => RuntimeRequest::File {
            worktree,
            relative_path: String::new(),
            operation: FileOperation::ListAll {
                max_results,
                include_ignored,
                exclude,
                candidates: (!candidate.is_empty()).then_some(candidate),
            },
        },
        Action::ListMarkdownDocuments { worktree } => RuntimeRequest::File {
            worktree,
            relative_path: String::new(),
            operation: FileOperation::ListMarkdownDocuments,
        },
        Action::HostPathsExist {
            worktree,
            paths,
            files_only,
        } => RuntimeRequest::HostPathsExist {
            worktree,
            paths,
            files_only,
        },
        Action::PathsExist { worktree, paths } => RuntimeRequest::File {
            worktree,
            relative_path: String::new(),
            operation: FileOperation::PathsExist(paths),
        },
        Action::FormatText {
            worktree,
            path,
            input,
        } => {
            let content = read_text_input(&input, pairing_stdin, 6 * 1024 * 1024)?;
            anyhow::ensure!(
                content.encode_utf16().count() <= 2 * 1024 * 1024,
                "Formatter input exceeds two million UTF-16 units"
            );
            RuntimeRequest::File {
                worktree,
                relative_path: path,
                operation: FileOperation::Format { content },
            }
        }
        Action::ReadFile {
            worktree,
            path,
            through_links,
        } => RuntimeRequest::File {
            operation: if through_links {
                FileOperation::ReadThroughLinks
            } else {
                FileOperation::Read
            },
            worktree,
            relative_path: path,
        },
        Action::CreateFile { worktree, path } => RuntimeRequest::File {
            operation: FileOperation::CreateFile,
            worktree,
            relative_path: path,
        },
        Action::CreateDir {
            worktree,
            path,
            no_clobber,
        } => RuntimeRequest::File {
            operation: if no_clobber {
                FileOperation::CreateDirNoClobber
            } else {
                FileOperation::CreateDir
            },
            worktree,
            relative_path: path,
        },
        Action::DeleteDirectory {
            worktree,
            path,
            recursive: _,
        } => RuntimeRequest::File {
            worktree,
            relative_path: path,
            operation: FileOperation::DeleteDirectory,
        },
        Action::DeleteFile {
            worktree,
            path,
            expected_signature,
        } => RuntimeRequest::File {
            operation: FileOperation::Delete { expected_signature },
            worktree,
            relative_path: path,
        },
        Action::CopyDirectory(DirectoryTransfer { worktree, from, to }) => RuntimeRequest::File {
            worktree,
            relative_path: from,
            operation: FileOperation::CopyDirectory { destination: to },
        },
        Action::RenameDirectory(DirectoryTransfer { worktree, from, to }) => RuntimeRequest::File {
            worktree,
            relative_path: from,
            operation: FileOperation::RenameDirectory { destination: to },
        },
        Action::CopyFile(input) => input.request(FileTransfer::Copy),
        Action::RenameFile(input) => input.request(FileTransfer::Rename),
        Action::FileSignature { worktree, path } => RuntimeRequest::File {
            operation: FileOperation::DiskSignature,
            worktree,
            relative_path: path,
        },
        Action::WriteFile {
            staged,
            worktree,
            path,
            expected_signature,
            allow_missing,
            input,
        } => {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if staged
                || (input != std::path::Path::new("-") && input.metadata()?.len() > 128 * 1024)
            {
                anyhow::ensure!(
                    !cli.relay_mobile && input != std::path::Path::new("-"),
                    "Choose a regular input file and a runtime pairing for staged saving"
                );
                let reply = ruca_remote::upload::save(
                    runtime_offer()?,
                    route(),
                    &worktree,
                    &path,
                    &input,
                    &expected_signature,
                    allow_missing,
                )
                .await?;
                serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
                println!();
                return Ok(reply["ok"] == true && reply["result"]["ok"] == true);
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            anyhow::ensure!(!staged, "Staged saving requires a desktop runtime client");
            let content = read_edit_text(&input, pairing_stdin, 128 * 1024)?;
            let operation = if allow_missing {
                FileOperation::WriteOrRestoreIfUnchanged {
                    content,
                    expected_signature,
                }
            } else {
                FileOperation::WriteIfUnchanged {
                    content,
                    expected_signature,
                }
            };
            RuntimeRequest::File {
                operation,
                worktree,
                relative_path: path,
            }
        }
        Action::Stat {
            worktree,
            path,
            through_links,
        } => RuntimeRequest::File {
            operation: if through_links {
                FileOperation::StatThroughLinks
            } else {
                FileOperation::Stat
            },
            worktree,
            relative_path: path,
        },
    };
    let repo_create = matches!(&request, RuntimeRequest::RepoCreate { .. });
    let reply = if cli.relay_mobile {
        let RuntimeRequest::Catalog(query) = request else {
            anyhow::bail!("This inspection requires a runtime access link")
        };
        let mut link = String::new();
        input()?.take(132_097).read_to_string(&mut link)?;
        anyhow::ensure!(link.len() <= 132_096, "Access link is too long");
        ruca_remote::relay::inspect(&link, query).await?
    } else {
        let offer = runtime_offer()?;
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            match (cli.ssh, cli.wsl) {
                (Some(alias), _) => {
                    ruca_remote::ssh::inspect_via_ssh(&alias, offer, request).await?
                }
                (_, Some(distro)) => {
                    ruca_remote::wsl::inspect_via_wsl(&distro, offer, request).await?
                }
                _ => inspect(offer, request).await?,
            }
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            inspect(offer, request).await?
        }
    };
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Some((key, id, path)) = jira_output
        && reply["ok"] == true
    {
        let saved = ruca_remote::jira_tasks::save_image(&reply["result"], &key, &id, &path)?;
        serde_json::to_writer_pretty(
            io::stdout().lock(),
            &serde_json::json!({"ok":true,"result":saved}),
        )?;
        println!();
        return Ok(true);
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Some(path) = avatar_output
        && reply["ok"] == true
    {
        let mut value: ruca_sessions::chat::bots::avatar::Portrait =
            serde_json::from_value(reply["result"].clone())?;
        value.save_new(&path)?;
        value.png = None;
        serde_json::to_writer_pretty(
            io::stdout().lock(),
            &serde_json::json!({"ok":true,"result":value}),
        )?;
        println!();
        return Ok(true);
    }
    serde_json::to_writer_pretty(io::stdout().lock(), &reply)?;
    println!();
    Ok(reply["ok"] == true
        && reply["result"]["ok"] != false
        && (!repo_create || reply["result"]["repo"].is_object())
        && (!git_commit || reply["result"]["success"] == true)
        && (!rebase_step
            || matches!(
                reply["result"]["outcome"].as_str(),
                Some("completed" | "inspected")
            )))
}

#[derive(clap::Args)]
struct GitlabEditFields {
    #[arg(long)]
    repo: String,
    #[arg(long, requires = "path")]
    host: Option<String>,
    #[arg(long, requires = "host")]
    path: Option<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    #[arg(long)]
    body_file: Option<PathBuf>,
    #[arg(long)]
    add_label: Vec<String>,
    #[arg(long)]
    remove_label: Vec<String>,
}
impl GitlabEditFields {
    fn request(
        self,
        pairing_stdin: bool,
    ) -> Result<(String, Option<serde_json::Value>, serde_json::Value)> {
        let body = match self.body_file {
            Some(p) => Some(read_edit_text(&p, pairing_stdin, 64 * 1024)?),
            None => self.body,
        };
        let mut updates = serde_json::json!({"title":self.title,"body":body,"addLabels":self.add_label,"removeLabels":self.remove_label});
        updates.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        Ok((
            self.repo,
            self.host
                .zip(self.path)
                .map(|(host, path)| serde_json::json!({"host":host,"path":path})),
            updates,
        ))
    }
}
#[derive(clap::Args)]
struct GitlabComment {
    #[arg(long)]
    repo: String,
    #[arg(long,visible_alias="number",value_parser=clap::value_parser!(u64).range(1..=9_007_199_254_740_991))]
    iid: u64,
    #[arg(long, requires = "path")]
    host: Option<String>,
    #[arg(long, requires = "host")]
    path: Option<String>,
    #[arg(
        long,
        conflicts_with = "body_file",
        required_unless_present = "body_file"
    )]
    body: Option<String>,
    #[arg(long)]
    body_file: Option<PathBuf>,
}
impl GitlabComment {
    fn request(
        self,
        target: impl FnOnce(u64) -> ruca_remote::GitlabCommentTarget,
        pairing_stdin: bool,
    ) -> Result<RuntimeRequest> {
        let body = match self.body_file {
            Some(p) => read_text_input(&p, pairing_stdin, 65536)?,
            None => self.body.unwrap_or_default(),
        };
        let reference = self
            .host
            .zip(self.path)
            .map(|(host, path)| serde_json::json!({"host":host,"path":path}));
        let target = target(self.iid);
        Ok(RuntimeRequest::GitlabAddComment {
            repo: self.repo,
            target,
            reference,
            body,
        })
    }
}
fn read_edit_text(path: &std::path::Path, pairing_stdin: bool, max: u64) -> Result<String> {
    let content = read_text_input(path, pairing_stdin, max)?;
    anyhow::ensure!(
        !content.contains('\0'),
        "Supply UTF-8 text up to {max} bytes without NUL bytes"
    );
    Ok(content)
}

fn read_text_input(path: &std::path::Path, pairing_stdin: bool, max: u64) -> Result<String> {
    let input: Box<dyn Read> = if path == std::path::Path::new("-") {
        anyhow::ensure!(
            !pairing_stdin,
            "Choose a pairing file when edit content comes from stdin"
        );
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(path)?)
    };
    let mut content = String::new();
    input.take(max + 1).read_to_string(&mut content)?;
    anyhow::ensure!(
        content.len() as u64 <= max,
        "Supply UTF-8 text up to {max} bytes"
    );
    Ok(content)
}

#[cfg(test)]
fn on_cli_stack(check: fn()) {
    // The unoptimized Clap command tree needs the standard executable's main-thread stack.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(check)
        .unwrap()
        .join()
        .unwrap()
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
#[test]
fn guarded_fit_cli_keeps_legacy_restore_and_requires_a_complete_selection() {
    on_cli_stack(|| {
        let terminal = "11111111-1111-4111-8111-111111111111";
        let owner = "22222222-2222-4222-8222-222222222222";
        let generation = "33333333-3333-4333-8333-333333333333";
        let parse = |command: &str, args: &[&str]| {
            Cli::try_parse_from(
                ["ruca-remote", command, terminal]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        let resize = "terminal-resize";
        assert!(matches!(
            parse(resize, &["--restore"]).unwrap().query,
            Action::TerminalResize {
                guarded: false,
                restore: true,
                ..
            }
        ));
        assert!(matches!(
            parse(resize, &["--guarded", "--rows", "25", "--cols", "90"])
                .unwrap()
                .query,
            Action::TerminalResize {
                guarded: true,
                restore: false,
                ..
            }
        ));
        let dimensions = ["--rows", "25", "--cols", "90"];
        assert!(
            parse(
                resize,
                &[
                    "--restore",
                    "--client-id",
                    "viewer",
                    "--request-id",
                    generation
                ]
            )
            .is_ok()
        );
        assert!(
            parse(
                resize,
                &[&dimensions[..], &["--client-id", "viewer"]].concat()
            )
            .is_ok()
        );
        assert!(
            parse(
                resize,
                &[
                    &dimensions[..],
                    &["--guarded", "--owner", owner, "--request-id", generation]
                ]
                .concat()
            )
            .is_ok()
        );
        for args in [
            &["--guarded", "--restore"][..],
            &["--owner", owner, "--restore"],
            &["--restore", "--owner", owner, "--client-id", "viewer"],
            &["--restore", "--rows", "25"],
            &["--guarded", "--cols", "90"],
            &["--guarded", "--rows", "25"],
        ] {
            assert!(parse(resize, args).is_err(), "{args:?}");
        }
        for extra in [
            &["--owner", owner][..],
            &["--owner", owner, "--client-id", "viewer"],
            &["--guarded", "--client-id", "viewer"],
            &["--guarded", "--owner", owner, "--client-id", "viewer"],
            &["--generation", generation],
        ] {
            assert!(
                parse(resize, &[&dimensions[..], extra].concat()).is_err(),
                "{extra:?}"
            );
        }
        let restore = "terminal-restore-fit";
        let args = ["--owner", owner, "--generation", generation];
        assert!(matches!(
            parse(restore, &args).unwrap().query,
            Action::TerminalRestoreFit { .. }
        ));
        assert!(parse(restore, &args[..2]).is_err());
        assert!(parse(restore, &args[2..]).is_err());
        for extra in [
            &["--rows", "40"][..],
            &["--restore"],
            &["--guarded"],
            &["--client-id", "viewer"],
        ] {
            assert!(
                parse(restore, &[&args[..], extra].concat()).is_err(),
                "{extra:?}"
            );
        }
    });
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
#[test]
fn terminal_recover_pane_cli_only_accepts_read_options() {
    on_cli_stack(|| {
        let args = [
            "ruca-remote",
            "terminal-recover-pane",
            "repo::/work",
            "11111111-1111-4111-8111-111111111111",
        ];
        let cli =
            Cli::try_parse_from(args.into_iter().chain(["--follow", "--after-byte", "7"])).unwrap();
        assert!(matches!(
            cli.query,
            Action::TerminalRecoverPane {
                follow: true,
                after_byte: Some(7),
                ..
            }
        ));
        for extra in [
            &["--after-byte", "1"][..],
            &["--follow", "--after-byte", "18446744073709551615"],
            &["--restart"],
            &["--command", "echo"],
            &["--input", "text"],
        ] {
            assert!(Cli::try_parse_from(args.into_iter().chain(extra.iter().copied())).is_err());
        }
    });
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
#[test]
fn repo_clone_cli_requires_explicit_cancellation_support_for_an_operation_id() {
    on_cli_stack(|| {
        let base = [
            "ruca-remote",
            "repo-clone",
            "--url",
            "/source",
            "--destination",
            "/work",
        ];
        let id = "7d9c96ef-3bb0-4a31-97a3-ce765792e379";
        let parse =
            |args: &[&str]| Cli::try_parse_from(base.into_iter().chain(args.iter().copied()));
        assert!(matches!(
            parse(&[]).unwrap().query,
            Action::RepoClone {
                cancellable: false,
                ..
            }
        ));
        assert!(parse(&["--operation-id", id]).is_err());
        assert!(matches!(
            parse(&["--operation-id", id, "--cancellable"])
                .unwrap()
                .query,
            Action::RepoClone {
                cancellable: true,
                operation_id: Some(_),
                ..
            }
        ));
        assert!(parse(&["--cancellable", "--operation-id", "other"]).is_err());
    });
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
#[test]
fn browser_review_cli_accepts_only_the_two_proposal_commands() {
    use ruca_remote::browser::Action as Proposal;
    on_cli_stack(|| {
        let args = [
            "ruca-remote",
            "--pairing-file",
            "link",
            "browser",
            "--worktree",
            "/project",
        ];
        let blank = Cli::try_parse_from(args.into_iter().chain(["tab-create"])).unwrap();
        let Action::Browser(blank) = blank.query else {
            panic!("expected a browser proposal")
        };
        assert!(matches!(blank.action, Proposal::TabCreate { url: None }));
        let open = Cli::try_parse_from(
            args.into_iter()
                .chain(["open-url", "https://example.invalid/"]),
        )
        .unwrap();
        let Action::Browser(open) = open.query else {
            panic!("expected a browser proposal")
        };
        assert!(matches!(open.action, Proposal::OpenUrl { .. }));
        for command in ["open-url", "snapshot", "refresh", "execute", "back"] {
            assert!(Cli::try_parse_from(args.into_iter().chain([command])).is_err());
        }
    });
}

#[cfg(test)]
mod port_arguments {
    use super::*;
    #[test]
    fn project_field_json_is_a_typed_object_on_the_wire() {
        on_cli_stack(|| {
            let args = [
                "ruca-remote",
                "github-project-update-item-field",
                "--project-id",
                "P",
                "--item-id",
                "I",
                "--field-id",
                "F",
                "--value",
            ];
            let cli = Cli::try_parse_from(
                args.into_iter()
                    .chain([r#"{"kind":"number","number":2.5}"#]),
            )
            .unwrap();
            let Action::GithubProjectUpdateItemField { value, .. } = cli.query else {
                panic!("expected project field edit")
            };
            assert_eq!(value, serde_json::json!({"kind":"number","number":2.5}));
            assert!(Cli::try_parse_from(args.into_iter().chain(["{broken"])).is_err());
        });
    }

    #[test]
    fn workspace_ports_accepts_a_catalog_id_starting_with_a_dash() {
        on_cli_stack(|| {
            let cli =
                Cli::try_parse_from(["ruca-remote", "workspace-ports", "--repo", "-zExample"])
                    .unwrap();
            assert!(matches!(cli.query,Action::WorkspacePorts{repo:Some(id)} if id=="-zExample"));
        });
    }
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod peer_options_tests {
    use super::*;
    #[test]
    fn a_server_peer_is_independent_of_the_outer_connection_selector() {
        on_cli_stack(|| {
            let id = "00000000-0000-0000-0000-000000000001";
            let selected = Cli::try_parse_from([
                "ruca-remote",
                "--environment",
                "gateway",
                "server-introduce-chat",
                "--bot",
                id,
                "--root-session",
                id,
                "--peer",
                "origin",
            ])
            .unwrap();
            assert_eq!(selected.environment.as_deref(), Some("gateway"));
            assert!(
                matches!(selected.query,Action::ServerIntroduceChat {peer,..} if peer=="origin")
            );
            let explicit = Cli::try_parse_from([
                "ruca-remote",
                "--pairing-file",
                "local.link",
                "server-allow",
                "--bot",
                id,
                "--peer",
                "origin",
            ])
            .unwrap();
            assert!(explicit.environment.is_none());
            assert!(matches!(explicit.query,Action::ServerAllow {peer,..} if peer=="origin"));
        });
    }
}

#[cfg(test)]
mod bot_arguments {
    use super::*;
    #[test]
    fn board_fields_and_explicit_snooze_clear_round_trip() {
        on_cli_stack(|| {
            let id = uuid::Uuid::new_v4().to_string();
            let request = uuid::Uuid::new_v4().to_string();
            let args = [
                "ruca-remote",
                "bot",
                "snooze",
                "--bot",
                &id,
                "--request-id",
                &request,
                "--item",
                "7",
                "--revision",
                "3",
            ];
            assert!(Cli::try_parse_from(args).is_err());
            let cli = Cli::try_parse_from(args.into_iter().chain(["--clear"])).unwrap();
            let Action::Bot { command } = cli.query else {
                panic!()
            };
            let (method, params) = command.rpc();
            assert_eq!(method, "bots.items.owner.snooze");
            assert_eq!(
                params,
                Some(
                    serde_json::json!({"botId":id,"requestId":request,"item":7,"revision":3,"until":null,"clear":true})
                )
            );
            assert!(
                Cli::try_parse_from([
                    "ruca-remote",
                    "bot",
                    "remember",
                    "--bot",
                    &id,
                    "--text",
                    "new",
                    "--fact",
                    "old"
                ])
                .is_err()
            );
        });
    }
}

#[cfg(test)]
mod run_arguments {
    use super::*;

    #[test]
    fn task_dependencies_survive_cli_and_ambiguous_decisions_are_rejected() {
        on_cli_stack(|| {
            let run = uuid::Uuid::new_v4().to_string();
            let task = uuid::Uuid::new_v4().to_string();
            let bot = uuid::Uuid::new_v4().to_string();
            let required = uuid::Uuid::new_v4().to_string();
            let cli = Cli::try_parse_from([
                "ruca-remote",
                "run",
                "--worktree",
                "workspace",
                "add",
                &run,
                &task,
                "--bot",
                &bot,
                "--saved",
                "review",
                "--requires",
                &required,
            ])
            .unwrap();
            let Action::Run(request) = cli.query else {
                panic!()
            };
            let (method, params) = request.command.rpc();
            assert_eq!(method, "orchestration.taskCreate");
            assert_eq!(params.unwrap()["requires"][0], required);
            let args = [
                "ruca-remote",
                "run",
                "--worktree",
                "workspace",
                "decide",
                &bot,
                &task,
            ];
            assert!(Cli::try_parse_from(args).is_err());
            assert!(
                Cli::try_parse_from(args.into_iter().chain(["--choice", "review", "--reject"]))
                    .is_err()
            );
        });
    }
}
