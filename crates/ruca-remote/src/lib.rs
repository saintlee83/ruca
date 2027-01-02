//! One-shot, authenticated inspection of a directly paired Orca v2 runtime.
#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
pub mod agent_teams;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod agent_updates;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod folder_args;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use folder_args::{FolderCreateArgs, FolderDeleteArgs, FolderPathArgs, FolderUpdateArgs};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod file_watch;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod history_usage;
mod hook_source;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod jira_stream;
pub mod linear_change;
mod linear_task;
pub mod linear_views;
pub mod local_base_sync;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod peer_desktops;
pub use hook_source::{HookSource, HookSourceArgs};
pub mod agent_accounts;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod agent_activity;
pub mod agent_chat;
pub mod agents;
pub mod auto_name;
pub mod bot_admin;
pub mod bot_tools;
pub mod bots;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod browser;
mod caller_parent;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod clipboard;
pub mod federation;
pub mod github_change;
pub mod github_items;
pub mod google;
pub mod jira_tasks;
pub mod managed;
pub mod mcp_servers;
pub mod orchestration;
pub mod plugins;
pub mod preflight;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod repo_clone;
pub mod restart_impact;
mod rpc_commands;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod run_mail;
pub mod schedules;
pub mod settings;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod skills;
pub mod task_folder;
pub mod usage;
pub mod workspace_space;
pub const TASK_FOLDER_STATUS: &str = "ruca.git.taskFolderStatus.v1";
pub const TASK_FOLDER_DIFF: &str = "ruca.git.taskFolderMemberDiff.v1";
pub const FOLDER_SHOW: &str = "ruca.folderShow.v1";
pub const HOST_PATHS: &str = "ruca.files.hostPathsExist.v1";
pub const GUARDED_FIT: &str = "ruca.terminal.guardedFit.v1";
pub const REVIEW_PROVIDER: &str = "ruca.hostedReview.detectProvider.v1";
pub const GITHUB_ISSUE_SOURCE: &str = "ruca.github.repoIssueSource.v1";
mod worktree_set;
pub use worktree_set::WorktreeSet;
pub mod cleanup;
pub use caller_parent::CallerContext;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use caller_parent::MissingParent;
mod mobile;
mod offer;
pub mod relay;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod ssh;
mod ssh_address;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod stdio_tunnel;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod terminal_follow;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod terminal_mux;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod upload;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod watch;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod wsl;
use anyhow::{Context, Result, anyhow, ensure};
use futures_util::{SinkExt, StreamExt};
pub use mobile::MobileProfile;
pub use mobile::artifacts::{
    MOBILE_ARTIFACTS, MobileArtifact, MobileEdition, MobilePage, MobilePreview,
};
pub use offer::Offer;
pub use ruca_transport::catalog::{Query, Report, WORKTREE_PATH_BYTES, display_reply};
use ruca_transport::catalog::{check_reply, rpc_request};
use ruca_transport::paired::{ClientHandshake, Session, Transport};
use serde_json::Value;
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        Error as SocketError, Message,
        protocol::{WebSocketConfig, frame::coding::CloseCode},
    },
};

fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(8 * 1024 * 1024 + 64))
        .max_frame_size(Some(8 * 1024 * 1024 + 64))
}

async fn text<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
) -> Result<String> {
    loop {
        match socket.next().await.ok_or(SocketError::ConnectionClosed)?? {
            Message::Text(frame) => return Ok(frame.to_string()),
            Message::Ping(_) => socket.flush().await?,
            Message::Pong(_) => (),
            Message::Close(frame) => {
                if let Some(frame) = frame
                    && !matches!(
                        frame.code,
                        CloseCode::Normal | CloseCode::Away | CloseCode::Restart | CloseCode::Again
                    )
                {
                    return Err(anyhow!(
                        "Runtime closed the WebSocket with status {}",
                        u16::from(frame.code)
                    ));
                }
                return Err(SocketError::ConnectionClosed.into());
            }
            _ => return Err(anyhow!("Expected a text frame from the runtime")),
        }
    }
}

mod artifacts;
pub use artifacts::{ArtifactQuery, ArtifactWrite, ArtifactWriteKind};

/// A person’s decision on a pending introduction.
#[derive(Clone, Copy, Debug, clap::ValueEnum, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerAskDecision {
    Once,
    Always,
    Deny,
}
impl ServerAskDecision {
    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::Deny => "deny",
        }
    }
}

/// An authenticated box between two pinned, persistent host identities.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PeerEnvelope {
    pub sender_key: String,
    pub nonce: String,
    pub ciphertext: String,
}

/// Host-to-host operations. Only the owner CLI builds and opens their
/// authenticated envelopes. Runtime clients cannot submit a plain-text reply.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PeerMailAction {
    Deliver,
    Pull,
    Ack,
    Return,
}

impl PeerMailAction {
    pub fn method(self) -> &'static str {
        match self {
            Self::Deliver => "orchestration.peerMailDeliver",
            Self::Pull => "orchestration.peerMailPull",
            Self::Ack => "orchestration.peerMailAck",
            Self::Return => "orchestration.peerMailReturn",
        }
    }
}

pub const PEER_MAIL_REPLIES: &str = "ruca.peerMail.replies.v1";

/// Select the registered workspace whose execution host owns agent discovery.
#[derive(Default, clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentScope {
    #[arg(long, allow_hyphen_values = true)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[arg(long, allow_hyphen_values = true)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    #[arg(long, requires = "worktree_id")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_host_id: Option<String>,
}
#[derive(clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubProjectCell {
    #[arg(long)]
    pub project_id: String,
    #[arg(long)]
    pub item_id: String,
    #[arg(long)]
    pub field_id: String,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}
/// Read the ordered summaries of one user or organization project.
#[derive(clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubProjectViews {
    #[arg(long)]
    pub owner: String,
    #[arg(long,value_parser=["organization","user"])]
    pub owner_type: String,
    #[arg(long,value_parser=clap::value_parser!(u32).range(1..=i32::MAX as i64))]
    pub project_number: u32,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}
#[derive(clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubProjectTable {
    #[command(flatten)]
    #[serde(flatten)]
    pub project: GithubProjectViews,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_number: Option<u32>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_name: Option<String>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_override: Option<String>,
}
#[derive(clap::Args, serde::Serialize)]
pub struct GithubProjectReference {
    pub input: String,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}
/// Read one local branch's hosted review. Results are bare by default for existing clients.
#[derive(clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostedBranch {
    #[arg(long)]
    pub repo: String,
    #[arg(long)]
    pub branch: String,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_head_oid: Option<String>,
    #[arg(long)]
    pub force: bool,
    #[arg(long)]
    pub user_refresh: bool,
    #[arg(long)]
    pub report_read_outcome: bool,
    #[arg(long)]
    pub active: bool,
    #[arg(long,value_parser=["interactive","status","background"])]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub admission_tier: Option<String>,
    #[arg(long)]
    #[serde(rename = "linkedGitHubPR", skip_serializing_if = "Option::is_none")]
    pub linked_github_pr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "fallbackGitHubPR", skip_serializing_if = "Option::is_none")]
    pub fallback_github_pr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "linkedGitLabMR", skip_serializing_if = "Option::is_none")]
    pub linked_gitlab_mr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "linkedBitbucketPR", skip_serializing_if = "Option::is_none")]
    pub linked_bitbucket_pr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "linkedGiteaPR", skip_serializing_if = "Option::is_none")]
    pub linked_gitea_pr: Option<u64>,
    #[arg(long)]
    #[serde(
        rename = "linkedAzureDevOpsPR",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_azure_devops_pr: Option<u64>,
}
/// Preview the checked-out branch's hosted review. An omitted direct-RPC upstream hint remains unknown.
#[derive(clap::Args, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostedReviewEligibility {
    #[arg(long)]
    pub repo: String,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[arg(long)]
    pub branch: String,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[arg(long,action=clap::ArgAction::Set,default_value_t=true)]
    pub has_upstream: bool,
    #[arg(long)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_uncommitted_changes: bool,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behind: Option<u64>,
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_head_oid: Option<String>,
    #[arg(long)]
    #[serde(rename = "linkedGitHubPR", skip_serializing_if = "Option::is_none")]
    pub linked_github_pr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "fallbackGitHubPR", skip_serializing_if = "Option::is_none")]
    pub fallback_github_pr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "linkedGitLabMR", skip_serializing_if = "Option::is_none")]
    pub linked_gitlab_mr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "linkedBitbucketPR", skip_serializing_if = "Option::is_none")]
    pub linked_bitbucket_pr: Option<u64>,
    #[arg(long)]
    #[serde(rename = "linkedGiteaPR", skip_serializing_if = "Option::is_none")]
    pub linked_gitea_pr: Option<u64>,
    #[arg(long)]
    #[serde(
        rename = "linkedAzureDevOpsPR",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_azure_devops_pr: Option<u64>,
}
#[derive(Clone, Copy, clap::ValueEnum)]
pub enum JiraIssueRead {
    Summary,
    Transitions,
}

#[derive(clap::Subcommand)]
pub enum JiraConnection {
    Status,
    ReadStatus,
    Test {
        #[arg(long)]
        site: Option<String>,
    },
}

#[derive(clap::Subcommand)]
pub enum JiraProjectRead {
    Types,
    Fields { issue_type_id: String },
    StatusOrder,
}
impl JiraProjectRead {
    fn rpc(self, site: String, project: String) -> (&'static str, Option<Value>) {
        let params = serde_json::json!({"siteId":site,"projectIdOrKey":project,"strict":true});
        match self {
            Self::Types => ("jira.listIssueTypes", Some(params)),
            Self::Fields { issue_type_id } => {
                let mut params = params;
                params["issueTypeId"] = issue_type_id.into();
                ("jira.listCreateFields", Some(params))
            }
            Self::StatusOrder => (
                "jira.getProjectStatusOrder",
                Some(serde_json::json!({"siteId":site,"projectKey":project})),
            ),
        }
    }
}

#[derive(clap::Subcommand)]
pub enum JiraSiteRead {
    /// List saved filters, including their JQL.
    FavouriteFilters,
    /// Search the approved site member directory.
    Users {
        query: Option<String>,
        /// Show users assignable to this approved issue.
        #[arg(long)]
        issue: Option<String>,
    },
    Projects,
    Priorities,
}

impl JiraSiteRead {
    fn rpc(self, site: String) -> (&'static str, Option<Value>) {
        let mut params = serde_json::json!({"siteId":site});
        let method = match self {
            Self::FavouriteFilters => "jira.listFavouriteFilters",
            Self::Users { query, issue } => {
                if let Some(q) = query {
                    params["query"] = q.into();
                }
                if let Some(key) = issue {
                    params["key"] = key.into();
                    params["strict"] = true.into();
                    "jira.listAssignableUsers"
                } else {
                    "jira.searchUsers"
                }
            }
            Self::Projects => {
                params["strict"] = true.into();
                "jira.listProjects"
            }
            Self::Priorities => {
                params["strict"] = true.into();
                "jira.listPriorities"
            }
        };
        (method, Some(params))
    }
}

/// Manage a local hook explicitly selected by its runtime owner.
#[derive(clap::Subcommand)]
pub enum WebhookCommand {
    /// Remove the selected hook and its event trigger.
    Delete {
        #[arg(long)]
        hook: String,
    },
    /// Start one real saved task. Retry with the same operation ID.
    Sample {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        operation_id: String,
    },
    Call {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        call: String,
    },
    Check {
        #[arg(long)]
        hook: String,
        #[arg(long)]
        text_contains: Option<String>,
        /// Original filter object, including where clauses and subject selection.
        #[arg(long, conflicts_with="text_contains",value_parser=|s:&str|serde_json::from_str::<serde_json::Value>(s))]
        filters: Option<Value>,
    },
    List {
        #[arg(long)]
        bot: uuid::Uuid,
    },
    Card {
        #[arg(long)]
        hook: String,
    },
    Calls {
        #[arg(long)]
        hook: String,
    },
    Pause {
        #[arg(long)]
        hook: String,
    },
    Resume {
        #[arg(long)]
        hook: String,
    },
}

pub struct GitlabInlinePosition {
    pub file: String,
    pub old_file: Option<String>,
    pub line: u32,
    pub base_sha: String,
    pub start_sha: String,
    pub head_sha: String,
}
pub enum GitlabCommentTarget {
    Inline(u64, GitlabInlinePosition),
    Issue(u64),
    MergeRequest(u64),
}

/// Result requested when opening an operator-approved terminal file link.
#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum TerminalFileView {
    Resolve,
    Text,
    Preview,
    Stat,
    Chunk,
}

/// A sleep confirmation is scoped to one host's reviewed selection.
#[derive(Clone, Copy, Debug)]
pub enum SleepAction {
    Preview,
    Apply(uuid::Uuid),
    Cancel(uuid::Uuid),
}

/// One-shot operations available to directly paired runtime clients.
pub enum RuntimeRequest {
    LocalBaseSync(local_base_sync::Request),
    JiraConnection(JiraConnection),
    JiraSite(JiraSiteRead, String),
    JiraProject(JiraProjectRead, String, String),
    JiraTasks(Box<jira_tasks::Request>),
    JiraIssue(JiraIssueRead, String, String),
    JiraCreate(Value),
    JiraFields {
        site: String,
        key: String,
        updates: Value,
    },
    JiraComment {
        site: String,
        key: String,
        body: String,
    },
    LinearStatus,
    LinearSelectWorkspace(String),
    LinearTestConnection(Option<String>),
    LinearViews(linear_views::Views),
    LinearTeams(linear_views::Teams, Option<String>, bool),
    LinearProjects(linear_views::Projects),
    LinearChange(Box<linear_change::Request>),
    LinearIssues(linear_views::Issues),
    ProjectGroups,
    ProjectGroupMove {
        repo: String,
        group_id: Option<String>,
        order: Option<f64>,
    },
    ProjectGroupCreate {
        name: String,
        parent_group_id: String,
        parent_path: Option<String>,
        created_from: Option<String>,
    },
    ProjectGroupDelete {
        id: String,
    },
    ProjectGroupScanNested {
        path: String,
    },
    ProjectGroupImportNested {
        parent_path: String,
        group_name: String,
        project_paths: Vec<String>,
        mode: String,
    },
    ProjectGroupHooks {
        id: String,
        background: bool,
    },
    ProjectGroupUpdate {
        id: String,
        updates: Value,
    },
    ProjectGroupUpdateMany {
        mutations: Value,
    },
    CleanupScan(Value),
    CleanupCached,
    CleanupChatHistoryUsage,
    CleanupOldChats,
    RestartImpact,
    McpServers(mcp_servers::Command),
    TaskFolderStatus(task_folder::Status),
    TaskFolderMemberDiff(task_folder::MemberDiff),
    WorkspaceSpace(workspace_space::Command),
    HostPathsExist {
        worktree: String,
        paths: Vec<String>,
        files_only: bool,
    },
    CleanupRun {
        request_id: uuid::Uuid,
        unsaved: Vec<String>,
    },
    CleanupReport,
    CleanupPreview {
        params: Value,
        unsaved: Vec<String>,
    },
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Skills(Box<skills::Request>),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    ClipboardImage(Vec<u8>),
    ReleaseImage(String),
    Agent(Box<agents::Command>),
    AgentAccounts(Box<agent_accounts::Command>),
    ChatList,
    ChatRecovery,
    ChatCreate(Option<uuid::Uuid>),
    Chat(Box<agent_chat::Request>),
    Run(Box<orchestration::Request>),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    RunMail(Box<run_mail::Request>),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    AgentActivity(Box<agent_activity::Request>),
    Schedule(Box<schedules::Command>),
    BotAdmin(Box<bot_admin::Command>),
    BotTools(Box<bot_tools::Request>),
    Bot(Box<bots::Command>),
    Google(Box<google::Command>),
    Managed(Box<managed::Command>),
    Plugin(Box<plugins::Command>),
    Webhook(WebhookCommand),
    WorktreeLineageList,
    WorktreeOrder(Vec<String>),
    RepoHidden {
        repo: String,
        hidden: bool,
    },
    RepoReorder(Vec<String>),
    RepoUnregister(String),
    WorktreeActivate(String),
    WorktreeSet(WorktreeSet),
    WorktreeResolveCallerParent(CallerContext),
    PhysicalArchive {
        worktree: String,
        restore: bool,
    },
    RemoveGrantedWorktree(String),
    CreateGrantedWorktree {
        repo: String,
        name: String,
        base: Option<String>,
        parent: Option<String>,
        no_parent: bool,
        context: CallerContext,
    },
    RetiredWorktreeNames {
        repo: String,
    },
    DetectedWorktrees {
        repo: String,
    },
    PreviewNestedRemoval {
        worktree: String,
    },
    Artifact {
        worktree: String,
        operation: ArtifactQuery,
    },
    PeerMail(PeerEnvelope),
    PeerWorker(federation::Action, PeerEnvelope),
    PeerMailExchange(PeerMailAction, PeerEnvelope),
    IntroduceChat {
        bot: uuid::Uuid,
        environment: String,
        root: uuid::Uuid,
    },
    ServerAllowances {
        bot: uuid::Uuid,
    },
    ServerAllow {
        bot: uuid::Uuid,
        environment: String,
    },
    ServerDisallow {
        bot: uuid::Uuid,
        server_key: String,
    },
    ServerAsks {
        bot: Option<uuid::Uuid>,
    },
    ServerAskDecide {
        message: uuid::Uuid,
        decision: ServerAskDecision,
    },
    ServerIntroduction {
        sender_key: String,
        nonce: String,
        ciphertext: String,
    },
    Catalog(Query),
    FolderWorkspaces,
    FolderShow(String),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderPathStatus(ruca_workspace::folders::Selector),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderUpdate(ruca_workspace::folders::Update),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderDelete(ruca_workspace::folders::Delete),
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    FolderCreate(ruca_workspace::folders::Create),
    Projects,
    ProjectSetups,
    ChatAttachmentPreview {
        path: String,
    },
    ChatAttachmentRange {
        path: String,
        offset: u64,
        length: u32,
        snapshot: Option<String>,
    },
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Quick {
        repo: Option<String>,
        mutation: Option<ruca_sessions::chat::quick::Mutation>,
    },
    AgentSettings(Option<settings::Change>),
    Usage(usage::Query),
    WorktreePs {
        limit: Option<u64>,
        snapshot: bool,
        after: Option<String>,
        delta: bool,
        include_agent_wait: bool,
    },
    AutomaticWorkStatus,
    AutomaticWorkResume,
    HostPlatform,
    ListSessions(Value),
    SessionResume {
        file_path: String,
        agent: String,
        session_id: Option<String>,
    },
    RemoveImport {
        file_path: String,
        agent: String,
        session_id: Option<String>,
        version: String,
    },
    SessionHandoff {
        params: Value,
        prompts: bool,
    },
    SearchSessions(Value),
    SessionSearchStatus,
    SetSessionSearchEnabled(bool),
    SessionTitles {
        agent: String,
        ids: Vec<String>,
    },
    BrowseServerDir {
        path: String,
    },
    DeclareAccount(Value),
    DeclareClient {
        id: String,
    },
    PeerDesktops {
        id: Option<String>,
    },
    ProbePortPage {
        host: String,
        port: u16,
        protocol: String,
    },
    WorkspacePorts {
        repo: Option<String>,
    },
    WorkspacePortStop {
        repo: Option<String>,
        pid: u32,
        port: u16,
    },
    WorkspaceHostPortStop {
        worktree: String,
        execution_host_id: String,
        pid: u32,
        port: u16,
    },
    WorkspaceHostPorts {
        worktree: String,
    },
    HostMemory,
    ActivityStats,
    EnvironmentDoctor {
        path: String,
    },
    DetectAgents {
        refresh: bool,
    },
    DetectWorkspaceAgents(AgentScope),
    DetectReviewProvider {
        repo: String,
    },
    GithubRepoIssueSource {
        repo: String,
        preference: Option<String>,
    },
    AgentModels(preflight::AgentModels),
    AutoName(auto_name::Request),
    RefreshWorkspaceAgents {
        scope: AgentScope,
        report: bool,
    },
    ProjectLaunchContext {
        repo: String,
    },
    Preflight {
        force: bool,
    },
    GitlabDiagnoseAuth,
    InstalledAgents {
        worktree_id: Option<String>,
        repo_id: Option<String>,
        worktree_host_id: Option<String>,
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
    SshTargets,
    HostTerminalCapabilities,
    RemoteTerminalCapabilities {
        target: String,
    },
    RemoteAgents {
        target: String,
    },
    SshState {
        target: String,
    },
    SshRemove {
        target: String,
    },
    SshAdd {
        target: String,
        address: String,
    },
    SshUpdateAddress {
        target: String,
        address: String,
        label: String,
    },
    SshUpdateLabel {
        target: String,
        address: String,
        label: String,
    },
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
        worktree: String,
    },
    FindReferences {
        query: String,
        repo: Option<String>,
        worktree: Option<String>,
        archived: bool,
        limit: u16,
    },
    GitCommitAction {
        worktree: String,
        commit_id: String,
        revert: bool,
        approval: Option<uuid::Uuid>,
    },
    GitAdvance {
        worktree: String,
        branch: String,
        expected_head: String,
        target_head: String,
        fetch: bool,
    },
    GitFetch {
        worktree: String,
        branch: String,
    },
    WorktreePrefetch {
        repo: String,
        branch: String,
    },
    ReviewBase {
        repo: String,
        number: u32,
        gitlab: bool,
    },
    GitDraftModels {
        worktree: String,
    },
    GitDraft {
        worktree: String,
        base: Option<String>,
        generation_id: uuid::Uuid,
        stream: bool,
    },
    GitCancelDraft {
        worktree: String,
        review: bool,
        generation_id: uuid::Uuid,
    },
    Git {
        worktree: String,
        operation: GitOperation,
    },
    RepoClone {
        url: String,
        destination: String,
        folder_name: Option<String>,
    },
    RepoCheckCloneTarget {
        url: String,
        destination: String,
        folder_name: Option<String>,
    },
    RepoCreate {
        parent_path: String,
        name: String,
        folder: bool,
    },
    RepoAdd {
        path: String,
        folder: bool,
        display_name: Option<String>,
    },
    RepoSetupScriptImports {
        selector: String,
    },
    RepoWriteIssueCommand {
        selector: String,
        content: String,
    },
    RepoHookSource {
        selector: String,
        check: bool,
        source: HookSource,
    },
    RepoHooks {
        selector: String,
        check: bool,
    },
    RepoIssueCommand {
        selector: String,
    },
    RepoSetBaseRef {
        selector: String,
        name: String,
    },
    GithubFieldOptions {
        owner: String,
        repo: String,
        host: Option<String>,
        /// None selects labels. Some selects assignees with optional current logins.
        seed_logins: Option<Vec<String>>,
    },
    RepoGithubLogin {
        repo: String,
        binding: Option<Value>,
    },
    GithubBindableAccounts {
        repo: String,
        refresh_capability: bool,
    },
    GithubValidateAccount {
        repo: String,
        host: String,
        user: String,
    },
    GithubChange(Box<github_change::Request>),
    Github(Box<github_items::Request>),
    GithubProjectViews(GithubProjectViews),
    GithubProjectTable(GithubProjectTable),
    GithubProjectCell {
        cell: GithubProjectCell,
        value: Option<Value>,
    },
    GithubProjectsAccessible {
        host: Option<String>,
    },
    GithubProjectResolveRef(GithubProjectReference),
    GithubUpdateIssueType {
        owner: String,
        repo: String,
        host: Option<String>,
        number: u32,
        type_id: Option<String>,
    },
    GithubIssueTypes {
        owner: String,
        repo: String,
        host: Option<String>,
    },
    HostedReviewEligibility(HostedReviewEligibility),
    HostedReviewForBranch(HostedBranch),
    HostedReviewCreate {
        repo: String,
        worktree: Option<String>,
        provider: String,
        base: String,
        head: Option<String>,
        title: String,
        body: Option<String>,
        draft: bool,
        use_template: bool,
    },
    HostedReviewCreateStacked {
        repo: String,
        worktree: Option<String>,
        provider: String,
        base: String,
        head: String,
        title: String,
        body: Option<String>,
        draft: bool,
        use_template: bool,
    },
    GitlabListIssues {
        repo: String,
        state: Option<String>,
        page: Option<u32>,
        limit: Option<u32>,
        assignee: Option<String>,
    },
    GitlabListMrs {
        repo: String,
        state: Option<String>,
        page: Option<u32>,
        per_page: Option<u32>,
        query: Option<String>,
        involvement: Option<String>,
    },
    GitlabListWorkItems {
        repo: String,
        state: Option<String>,
        page: Option<u32>,
        per_page: Option<u32>,
        query: Option<String>,
    },
    GitlabAddComment {
        repo: String,
        target: GitlabCommentTarget,
        reference: Option<Value>,
        body: String,
    },
    GitlabTodos {
        repo: String,
        done: bool,
        page: u32,
        limit: u32,
    },
    GitlabJobTrace {
        repo: String,
        job_id: u64,
        offset: usize,
        log_excerpt: bool,
    },
    GitlabRetryJob {
        repo: String,
        job_id: u64,
        pipeline_id: u64,
    },
    GitlabRateLimit {
        host: Option<String>,
        force: bool,
    },
    GitlabListLabels(String),
    GitlabListAssignableUsers(String),
    GitlabUpdateMr {
        repo: String,
        reference: Option<Value>,
        iid: u64,
        updates: Value,
    },
    GitlabCreateIssue {
        repo: String,
        title: String,
        body: String,
        id: uuid::Uuid,
    },
    GitlabUpdateIssue {
        repo: String,
        reference: Option<Value>,
        number: u64,
        updates: Value,
    },
    GitlabMergeMr {
        repo: String,
        reference: Option<Value>,
        iid: u64,
        squash: bool,
        expected: Option<String>,
    },
    GitlabUpdateMrState {
        repo: String,
        reference: Option<Value>,
        iid: u64,
        closed: bool,
    },
    GitlabUpdateMrReviewers {
        repo: String,
        reference: Option<Value>,
        iid: u64,
        reviewer_ids: Vec<u64>,
    },
    GitlabResolveMrDiscussion {
        repo: String,
        reference: Option<Value>,
        iid: u64,
        discussion_id: String,
        resolved: bool,
    },
    GitlabWorkItemDetails {
        repo: String,
        reference: Option<Value>,
        kind: String,
        iid: u64,
        include: bool,
        viewer: Option<bool>,
    },
    GitlabWorkItemByPath {
        repo: String,
        host: String,
        path: String,
        kind: String,
        iid: u64,
    },
    GithubPrMergeQueue {
        selector: String,
        number: u64,
        sha: Option<String>,
        pr_repo: Option<Value>,
    },
    GithubPrChecks {
        selector: String,
        number: u64,
        sha: Option<String>,
        pr_repo: Option<Value>,
        no_cache: bool,
        user_refresh: bool,
        reason: Option<String>,
    },
    GithubPrCheckDetails {
        selector: String,
        check_run: Option<u64>,
        workflow_run: Option<u64>,
        check_name: Option<String>,
        url: Option<String>,
        pr_repo: Option<Value>,
    },
    RepoSearchRefs {
        selector: String,
        query: String,
        limit: Option<u64>,
        remote: bool,
    },
    RepoBaseRefDefault {
        selector: String,
    },
    RepoSaveSparsePreset {
        selector: String,
        id: Option<uuid::Uuid>,
        name: String,
        directories: Vec<String>,
    },
    RepoRemoveSparsePreset {
        selector: String,
        id: uuid::Uuid,
    },
    RepoSparsePresets {
        selector: String,
    },
    Repository {
        selector: String,
    },
    Worktree {
        selector: String,
    },
    Terminals {
        worktree: Option<String>,
        limit: Option<u16>,
        preview: bool,
    },
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    TerminalFileWrite {
        worktree: String,
        terminal: uuid::Uuid,
        path: String,
        expected_sha256: String,
        content: String,
    },
    TerminalFile {
        worktree: String,
        terminal: uuid::Uuid,
        path: String,
        view: TerminalFileView,
        offset: Option<u64>,
        length: Option<u32>,
    },
    TerminalResolveActive {
        worktree: Option<String>,
        require_unambiguous: bool,
    },
    TerminalRestore {
        worktree: String,
        source: uuid::Uuid,
    },
    TerminalCreate {
        worktree: String,
        mutation_id: uuid::Uuid,
    },
    TerminalStop {
        worktree: String,
        approval: Option<uuid::Uuid>,
    },
    TerminalRecovery {
        worktree: String,
        terminal: uuid::Uuid,
    },
    TerminalRecoverPane {
        worktree_id: String,
        terminal: uuid::Uuid,
    },
    WorktreeSleep {
        worktree: String,
        action: SleepAction,
        mark_chats_asleep: bool,
    },
    TerminalStopExact {
        worktree: String,
        terminal: uuid::Uuid,
        target_only: bool,
    },
    TerminalResolveIdentity {
        terminal: String,
    },
    TerminalInspectProcess {
        terminal: uuid::Uuid,
        scan_children: bool,
    },
    TerminalAgentStatus(uuid::Uuid),
    TerminalWait {
        terminal: uuid::Uuid,
        timeout_ms: u64,
    },
    TerminalLimit,
    TerminalSetLimit {
        max_terminals: u16,
        daemon_nonce: String,
    },
    TerminalScrollback {
        worktree: String,
        reference: String,
    },
    TerminalShow {
        terminal: String,
    },
    TerminalRead {
        terminal: String,
        cursor: Option<u64>,
        limit: Option<u16>,
        screen: bool,
    },
    TerminalControl {
        terminal: String,
        action: TerminalControl,
        request_id: Option<uuid::Uuid>,
    },
    File {
        operation: FileOperation,
        worktree: String,
        relative_path: String,
    },
}

pub enum GitOperation {
    CompleteMerge,
    SequencerContinue {
        operation: String,
    },
    AbortMerge {
        expected_run: Option<String>,
    },
    AbortRebase {
        expected_run: Option<String>,
    },
    SequencerAbort {
        operation: String,
        expected_run: Option<String>,
    },
    /// Read the current stop, which `ContinueRebase` must name.
    InspectRebase,
    ContinueRebase {
        head: String,
        step: String,
        incarnation: String,
    },
    Commit {
        message: String,
    },
    ResolveConflict {
        path: String,
        resolution: String,
    },
    RemoteFileUrl {
        path: String,
        line: u32,
        end: Option<u32>,
    },
    RemoteCommitUrl {
        sha: String,
    },
    Checkout {
        branch: String,
    },
    SwitchBranch {
        name: String,
    },
    CreateBranch {
        name: String,
        start: String,
    },
    AtRiskLocalFiles,
    SubmoduleStatus {
        path: String,
        area: Option<String>,
    },
    StageScope {
        scope: String,
    },
    Stage {
        paths: Vec<String>,
    },
    Discard {
        paths: Vec<String>,
    },
    Unstage {
        paths: Vec<String>,
    },
    MutationInFlight,
    ConflictOperation,
    Status {
        ignored: bool,
    },
    StatusWithOptions {
        ignored: bool,
        line_stats: bool,
        reuse: bool,
        base: Option<String>,
        bypass: bool,
        tier: Option<String>,
    },
    UpstreamStatus {
        push_target: Option<(String, String)>,
    },
    CheckIgnored {
        paths: Vec<String>,
    },
    Branches,
    Refs {
        query: Option<String>,
    },
    BranchCompare {
        base_ref: String,
    },
    BranchCompareWithTier {
        base_ref: String,
        tier: String,
    },
    CommitCompare {
        commit: String,
    },
    History {
        limit: Option<u16>,
        skip: Option<u32>,
        refs: Vec<String>,
        all: bool,
        token: Option<String>,
    },
    HistoryWithBase {
        limit: Option<u16>,
        skip: Option<u32>,
        refs: Vec<String>,
        all: bool,
        token: Option<String>,
        base_ref: Option<String>,
        branch_only: bool,
    },
    Diff {
        path: String,
        staged: bool,
        compare_against_head: bool,
        old_path: Option<String>,
    },
    BranchDiff {
        merge_base: String,
        head: String,
        path: String,
        old_path: Option<String>,
    },
    CommitDiff {
        commit: String,
        parent: Option<String>,
        path: String,
        old_path: Option<String>,
    },
    Blame {
        path: String,
        known_head: Option<String>,
    },
}
fn git_index_method(
    p: &mut Value,
    mut paths: Vec<String>,
    single: &'static str,
    bulk: &'static str,
) -> &'static str {
    if paths.len() == 1 {
        p["filePath"] = paths.remove(0).into();
        single
    } else {
        p["filePaths"] = paths.into();
        bulk
    }
}
impl GitOperation {
    fn rpc(self, worktree: String) -> (&'static str, Option<Value>) {
        let mut p = serde_json::json!({"worktree":worktree});
        let expect = |p: &mut Value, run: Option<String>| {
            if let Some(run) = run {
                p["expectedRunIdentity"] = run.into();
            }
        };
        let method = match self {
            Self::AbortMerge { expected_run } => {
                expect(&mut p, expected_run);
                "git.abortMerge"
            }
            Self::AbortRebase { expected_run } => {
                expect(&mut p, expected_run);
                "git.abortRebase"
            }
            Self::SequencerAbort {
                operation,
                expected_run,
            } => {
                p["operation"] = operation.into();
                expect(&mut p, expected_run);
                "git.sequencerAbort"
            }
            Self::InspectRebase => {
                p["action"] = "inspect".into();
                "git.continueRebase"
            }
            Self::ContinueRebase {
                head,
                step,
                incarnation,
            } => {
                p["action"] = "continue".into();
                p["expected"] =
                    serde_json::json!({"head":head,"step":step,"incarnation":incarnation});
                "git.continueRebase"
            }
            Self::CompleteMerge => "git.completeMerge",
            Self::SequencerContinue { operation } => {
                p["operation"] = operation.into();
                "git.sequencerContinue"
            }
            Self::RemoteFileUrl { path, line, end } => {
                p["relativePath"] = path.into();
                p["line"] = line.into();
                if let Some(end) = end {
                    p["endLine"] = end.into();
                }
                "git.remoteFileUrl"
            }
            Self::RemoteCommitUrl { sha } => {
                p["sha"] = sha.into();
                "git.remoteCommitUrl"
            }
            Self::Checkout { branch } => {
                p["branch"] = branch.into();
                "git.checkout"
            }
            Self::SwitchBranch { name } => {
                p["target"] = serde_json::json!({"kind":"local","name":name});
                "git.switchBranch"
            }
            Self::CreateBranch { name, start } => {
                p["name"] = name.into();
                p["startPoint"] = start.into();
                "git.createBranch"
            }
            Self::Commit { message } => {
                p["message"] = message.into();
                "git.commit"
            }
            Self::ResolveConflict { path, resolution } => {
                p["filePath"] = path.into();
                p["resolution"] = resolution.into();
                "git.resolveConflict"
            }
            Self::StageScope { scope } => {
                p["filePaths"] = serde_json::json!([]);
                p["scope"] = scope.into();
                "git.bulkStage"
            }
            Self::Stage { paths } => git_index_method(&mut p, paths, "git.stage", "git.bulkStage"),
            Self::Discard { paths } => {
                git_index_method(&mut p, paths, "git.discard", "git.bulkDiscard")
            }
            Self::Unstage { paths } => {
                git_index_method(&mut p, paths, "git.unstage", "git.bulkUnstage")
            }
            Self::MutationInFlight => "git.mutationInFlight",
            Self::AtRiskLocalFiles => "git.atRiskLocalFiles",
            Self::SubmoduleStatus { path, area } => {
                p["submodulePath"] = path.into();
                if let Some(area) = area {
                    p["area"] = area.into();
                }
                "git.submoduleStatus"
            }
            Self::ConflictOperation => "git.conflictOperation",
            Self::Status { ignored } => {
                p["includeIgnored"] = ignored.into();
                "git.status"
            }
            Self::StatusWithOptions {
                ignored,
                line_stats,
                reuse,
                base,
                bypass,
                tier,
            } => {
                p["includeIgnored"] = ignored.into();
                p["includeLineStats"] = line_stats.into();
                if reuse {
                    p["reuseLineStats"] = true.into();
                }
                if let Some(base) = base {
                    p["branchLineTotalMergeBase"] = base.into();
                }
                if bypass {
                    p["bypassEffectiveUpstreamNegativeCache"] = true.into();
                }
                if let Some(t) = tier {
                    p["admissionTier"] = t.into();
                }
                "git.status"
            }
            Self::UpstreamStatus { push_target } => {
                if let Some((remote, branch)) = push_target {
                    p["pushTarget"] = serde_json::json!({"remoteName":remote,"branchName":branch});
                }
                "git.upstreamStatus"
            }
            Self::CheckIgnored { paths } => {
                p["paths"] = serde_json::json!(paths);
                "git.checkIgnored"
            }
            Self::Branches => "git.localBranches",
            Self::Refs { query } => {
                if let Some(query) = query {
                    p["query"] = query.into();
                }
                "git.refs"
            }
            Self::BranchCompare { base_ref } => {
                p["baseRef"] = base_ref.into();
                "git.branchCompare"
            }
            Self::BranchCompareWithTier { base_ref, tier } => {
                p["baseRef"] = base_ref.into();
                p["admissionTier"] = tier.into();
                "git.branchCompare"
            }
            Self::CommitCompare { commit } => {
                p["commitId"] = commit.into();
                "git.commitCompare"
            }
            Self::History {
                limit,
                skip,
                refs,
                all,
                token,
            } => {
                return Self::HistoryWithBase {
                    limit,
                    skip,
                    refs,
                    all,
                    token,
                    base_ref: None,
                    branch_only: false,
                }
                .rpc(worktree);
            }
            Self::HistoryWithBase {
                limit,
                skip,
                refs,
                all,
                token,
                base_ref,
                branch_only,
            } => {
                if let Some(v) = base_ref {
                    p["baseRef"] = v.into();
                }
                if branch_only {
                    p["branchOnly"] = true.into();
                }
                if let Some(v) = limit {
                    p["limit"] = v.into();
                }
                if let Some(v) = skip {
                    p["skip"] = v.into();
                }
                if all {
                    p["refs"] = "all".into();
                } else if !refs.is_empty() {
                    p["refs"] = serde_json::json!(refs);
                }
                if let Some(v) = token {
                    p["historyToken"] = v.into();
                }
                "git.history"
            }
            Self::Diff {
                path,
                staged,
                compare_against_head,
                old_path,
            } => {
                p["filePath"] = path.into();
                p["staged"] = staged.into();
                if compare_against_head {
                    p["compareAgainstHead"] = true.into();
                }
                if let Some(old_path) = old_path {
                    p["oldPath"] = old_path.into();
                }
                "git.diff"
            }
            Self::BranchDiff {
                merge_base,
                head,
                path,
                old_path,
            } => {
                p["compare"] = serde_json::json!({"mergeBase":merge_base,"headOid":head});
                p["filePath"] = path.into();
                if let Some(old_path) = old_path {
                    p["oldPath"] = old_path.into();
                }
                "git.branchDiff"
            }
            Self::CommitDiff {
                commit,
                parent,
                path,
                old_path,
            } => {
                p["commitOid"] = commit.into();
                p["filePath"] = path.into();
                if let Some(v) = parent {
                    p["parentOid"] = v.into();
                }
                if let Some(v) = old_path {
                    p["oldPath"] = v.into();
                }
                "git.commitDiff"
            }
            Self::Blame { path, known_head } => {
                p["filePath"] = path.into();
                if let Some(v) = known_head {
                    p["knownHeadOid"] = v.into();
                }
                "git.blame"
            }
        };
        (method, Some(p))
    }
}

pub enum TerminalControl {
    ResetInputModes,
    Send {
        text: Option<String>,
        enter: bool,
        interrupt: bool,
    },
    Resize {
        client: String,
        size: Option<(u16, u16)>,
    },
    GuardedFit {
        owner: uuid::Uuid,
        rows: u16,
        cols: u16,
    },
    RestoreFit {
        owner: uuid::Uuid,
        generation: uuid::Uuid,
    },
}

#[derive(Default)]
pub struct FileSearch {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub include_pattern: Option<String>,
    pub exclude_pattern: Option<String>,
    pub max_results: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileTransfer {
    Copy,
    Rename,
}

pub enum FileOperation {
    Delete {
        expected_signature: Option<String>,
    },
    Format {
        content: String,
    },
    ReadPreview,
    ReadChatImage,
    DocPreview {
        entry: String,
        implicit_root: Option<String>,
        authorized_roots: Vec<String>,
        range: Option<(u64, u32, bool)>,
    },
    ReadChunk {
        offset: u64,
        length: u32,
    },
    Search(FileSearch),
    SearchPaths {
        query: String,
        limit: u8,
        quick_open: bool,
        include_ignored: bool,
        exclude: Vec<String>,
    },
    List,
    ListAll {
        max_results: Option<u16>,
        include_ignored: bool,
        exclude: Vec<String>,
        candidates: Option<Vec<String>>,
    },
    ListMarkdownDocuments,
    PathsExist(Vec<String>),
    Transfer {
        kind: FileTransfer,
        destination: String,
        expected_signature: Option<String>,
    },
    CreateFile,
    CreateDir,
    CreateDirNoClobber,
    DeleteDirectory,
    RenameDirectory {
        destination: String,
    },
    CopyDirectory {
        destination: String,
    },
    ReadDir {
        limit: Option<u16>,
        after: Option<(String, bool)>,
    },
    ReadDirWithLinkTypes {
        limit: Option<u16>,
        after: Option<(String, bool)>,
    },
    Read,
    Stat,
    ReadThroughLinks,
    StatThroughLinks,
    DiskSignature,
    ReadDirThroughLinks {
        limit: Option<u16>,
        after: Option<(String, bool)>,
        classify: bool,
    },
    WriteIfUnchanged {
        content: String,
        expected_signature: String,
    },
    WriteOrRestoreIfUnchanged {
        content: String,
        expected_signature: String,
    },
}

fn present_gitlab_fields(mut params: Value) -> Value {
    params.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    params
}
impl From<Query> for RuntimeRequest {
    fn from(query: Query) -> Self {
        Self::Catalog(query)
    }
}

impl RuntimeRequest {
    fn query_timeout(&self, default_seconds: u64) -> Duration {
        if matches!(self,Self::AutoName(request) if matches!(request.command,
            auto_name::Command::Retry{..} | auto_name::Command::Wait{..}))
        {
            return Duration::from_secs(125);
        }
        if let Self::Agent(command) = self
            && let agents::Command::Wait { timeout_ms, .. } = command.as_ref()
        {
            return Duration::from_millis((*timeout_ms).min(600_000) + 5000);
        }
        if matches!(self,Self::GithubChange(req) if matches!(req.command,github_change::Command::Upload{..}))
        {
            return Duration::from_secs(185);
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if matches!(self, Self::Skills(_) | Self::ClipboardImage(_)) {
            return Duration::from_secs(180);
        }
        if matches!(self, Self::Managed(_)) {
            return Duration::from_secs(300);
        }
        if matches!(self, Self::CleanupRun { .. } | Self::CleanupReport) {
            return Duration::from_secs(90);
        }
        if matches!(
            self,
            Self::GitCommitAction { .. }
                | Self::LocalBaseSync(_)
                | Self::GitAdvance { .. }
                | Self::Git {
                    operation: GitOperation::Checkout { .. }
                        | GitOperation::SwitchBranch { .. }
                        | GitOperation::CompleteMerge
                        | GitOperation::SequencerContinue { .. }
                        | GitOperation::AbortMerge { .. }
                        | GitOperation::AbortRebase { .. }
                        | GitOperation::SequencerAbort { .. }
                        | GitOperation::InspectRebase
                        | GitOperation::ContinueRebase { .. }
                        | GitOperation::Discard { .. },
                    ..
                }
        ) {
            return Duration::from_secs(375);
        }
        if matches!(
            self,
            Self::GitFetch { .. }
                | Self::WorktreePrefetch { .. }
                | Self::WorkspaceSpace(_)
                | Self::ReviewBase { .. }
                | Self::RepoClone { .. }
                | Self::GitDraft { .. }
                | Self::GitDraftModels { .. }
        ) {
            return Duration::from_secs(135);
        }
        if matches!(
            self,
            Self::HostedReviewCreateStacked { .. }
                | Self::HostedReviewCreate { .. }
                | Self::GitlabListIssues { .. }
                | Self::GitlabListMrs { .. }
                | Self::GitlabListWorkItems { .. }
                | Self::GitlabAddComment { .. }
                | Self::GitlabTodos { .. }
                | Self::GitlabJobTrace { .. }
                | Self::GitlabRetryJob { .. }
                | Self::GitlabRateLimit { .. }
                | Self::GitlabListLabels(..)
                | Self::GitlabListAssignableUsers(..)
                | Self::RepoGithubLogin { .. }
                | Self::GitlabUpdateMr { .. }
                | Self::GitlabCreateIssue { .. }
                | Self::GithubChange(_)
                | Self::Github(_)
                | Self::GithubProjectViews(_)
                | Self::GithubProjectTable(_)
                | Self::GithubProjectCell { .. }
                | Self::GithubProjectsAccessible { .. }
                | Self::GithubProjectResolveRef(_)
                | Self::GithubUpdateIssueType { .. }
                | Self::GitlabUpdateIssue { .. }
                | Self::GitlabMergeMr { .. }
                | Self::GitlabUpdateMrState { .. }
                | Self::GitlabUpdateMrReviewers { .. }
                | Self::GitlabResolveMrDiscussion { .. }
                | Self::GitlabWorkItemDetails { .. }
                | Self::GitlabWorkItemByPath { .. }
                | Self::HostedReviewEligibility(_)
                | Self::HostedReviewForBranch(_)
        ) {
            return Duration::from_secs(125);
        }
        if matches!(
            self,
            Self::File {
                operation: FileOperation::CopyDirectory { .. }
                    | FileOperation::RenameDirectory { .. }
                    | FileOperation::DeleteDirectory,
                ..
            } | Self::LinearViews(_)
                | Self::LinearTeams(..)
                | Self::LinearProjects(_)
                | Self::Google(_)
                | Self::BotTools(_)
                | Self::JiraConnection(..)
                | Self::JiraProject(..)
                | Self::JiraSite(..)
                | Self::JiraTasks(_)
                | Self::JiraIssue(..)
                | Self::JiraComment { .. }
                | Self::JiraCreate(_)
                | Self::JiraFields { .. }
                | Self::LinearChange(_)
                | Self::LinearIssues(_)
                | Self::LinearTestConnection(_)
        ) {
            return Duration::from_secs(180);
        }
        Duration::from_secs(
            if matches!(
                self,
                Self::CleanupPreview { .. }
                    | Self::CleanupScan(_)
                    | Self::CleanupCached
                    | Self::GithubPrCheckDetails { .. }
                    | Self::GithubPrChecks { .. }
                    | Self::GithubPrMergeQueue { .. }
                    | Self::GithubBindableAccounts { .. }
                    | Self::GithubValidateAccount { .. }
                    | Self::GithubIssueTypes { .. }
                    | Self::GithubFieldOptions { .. }
            ) {
                30
            } else {
                default_seconds
            },
        )
    }

    fn rpc(self) -> (&'static str, Option<Value>) {
        match self {
            Self::LinearViews(q) => q.rpc(),
            Self::LinearTeams(q, workspace, agent) => q.rpc(workspace, agent),
            Self::LinearProjects(q) => q.rpc(),
            Self::JiraConnection(command) => match command {
                JiraConnection::Status => ("jira.status", None),
                JiraConnection::ReadStatus => ("jira.readStatus", None),
                JiraConnection::Test { site } => (
                    "jira.testConnection",
                    site.map(|s| serde_json::json!({"siteId":s})),
                ),
            },
            Self::JiraProject(command, site, project) => command.rpc(site, project),
            Self::JiraSite(command, site) => command.rpc(site),
            Self::JiraCreate(params) => ("jira.createIssue", Some(params)),
            Self::JiraFields { site, key, updates } => (
                "jira.updateIssue",
                Some(serde_json::json!({"siteId":site,"key":key,"updates":updates})),
            ),
            Self::JiraComment { site, key, body } => (
                "jira.addIssueComment",
                Some(serde_json::json!({"key":key,"body":body,"siteId":site})),
            ),
            Self::JiraTasks(request) => request.into_rpc(),
            Self::JiraIssue(resource, site, key) => (
                match resource {
                    JiraIssueRead::Summary => "jira.lookupIssueSummary",
                    JiraIssueRead::Transitions => "jira.listTransitions",
                },
                Some(serde_json::json!({"key":key,"siteId":site,"strict":true})),
            ),
            Self::LinearChange(q) => q.into_rpc(),
            Self::LinearIssues(q) => q.rpc(),
            Self::LinearSelectWorkspace(id) => (
                "linear.selectWorkspace",
                Some(serde_json::json!({"workspaceId":id})),
            ),
            Self::LinearStatus => ("linear.status", None),
            Self::LinearTestConnection(workspace) => (
                "linear.testConnection",
                workspace.map(|w| serde_json::json!({"workspaceId":w})),
            ),
            Self::Artifact {
                worktree,
                operation,
            } => operation.rpc(worktree),
            Self::IntroduceChat {
                bot,
                environment,
                root,
            } => (
                "pairedServerAsks.introduce",
                Some(
                    serde_json::json!({"botId": bot, "environmentId": environment,"rootSession":format!("orca_session_id:{root}")}),
                ),
            ),
            Self::ServerAllowances { bot } => (
                "pairedServerAsks.allowances",
                Some(serde_json::json!({"botId":bot})),
            ),
            Self::ServerAllow { bot, environment } => (
                "pairedServerAsks.allow",
                Some(serde_json::json!({"botId":bot,"environmentId":environment})),
            ),
            Self::ServerDisallow { bot, server_key } => (
                "pairedServerAsks.disallow",
                Some(serde_json::json!({"botId":bot,"serverKey":server_key})),
            ),
            Self::ServerAsks { bot } => {
                let params = match bot {
                    Some(id) => serde_json::json!({"botId":id}),
                    None => serde_json::json!({}),
                };
                ("pairedServerAsks.list", Some(params))
            }
            Self::ServerAskDecide { message, decision } => (
                "pairedServerAsks.decide",
                Some(serde_json::json!({"messageId":message,"decision":decision})),
            ),
            Self::PeerMail(envelope) => ("ruca.peerMail", Some(serde_json::json!(envelope))),
            Self::PeerWorker(action, envelope) => {
                (action.method(), Some(serde_json::json!(envelope)))
            }
            Self::PeerMailExchange(action, envelope) => {
                (action.method(), Some(serde_json::json!(envelope)))
            }
            Self::ServerIntroduction {
                sender_key,
                nonce,
                ciphertext,
            } => (
                "pairedServerAsks.introduce",
                Some(
                    serde_json::json!({"senderKey":sender_key,"nonce":nonce,"ciphertext":ciphertext}),
                ),
            ),
            Self::Catalog(q) => (q.method(), None),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::FolderUpdate(req) => ("folderWorkspace.update", Some(serde_json::json!(req))),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::FolderCreate(req) => ("folderWorkspace.create", Some(serde_json::json!(req))),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::FolderDelete(req) => ("folderWorkspace.delete", Some(serde_json::json!(req))),
            Self::FolderWorkspaces => ("folderWorkspace.list", None),
            Self::FolderShow(id) => (
                "folderWorkspace.show",
                Some(serde_json::json!({"folderWorkspaceId":id})),
            ),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::FolderPathStatus(request) => (
                "folderWorkspace.getPathStatus",
                Some(serde_json::json!(request)),
            ),
            Self::Projects => ("project.list", None),
            Self::ProjectSetups => ("projectHostSetup.list", None),
            Self::LocalBaseSync(request) => request.into_rpc(),
            Self::GitCommitAction {
                worktree,
                commit_id,
                revert,
                approval,
            } => match approval {
                None => (
                    "ruca.git.commitActionPreview",
                    Some(
                        serde_json::json!({"worktree":worktree,"commitId":commit_id,"operation":if revert {"revert"}else{"cherry-pick"}}),
                    ),
                ),
                Some(approval) => (
                    if revert {
                        "git.revert"
                    } else {
                        "git.cherryPick"
                    },
                    Some(
                        serde_json::json!({"worktree":worktree,"commitId":commit_id,"approval":approval}),
                    ),
                ),
            },
            Self::GitAdvance {
                worktree,
                branch,
                expected_head,
                target_head,
                fetch,
            } => (
                if fetch { "git.pull" } else { "git.fastForward" },
                Some(
                    serde_json::json!({"worktree":worktree,"pushTarget":{"remoteName":"origin","branchName":branch},"expectedHead":expected_head,"targetHead":target_head}),
                ),
            ),
            Self::GitFetch { worktree, branch } => (
                "git.fetch",
                Some(
                    serde_json::json!({"worktree":worktree,"pushTarget":{"remoteName":"origin","branchName":branch}}),
                ),
            ),
            Self::WorktreePrefetch { repo, branch } => (
                "worktree.prefetchCreateBase",
                Some(
                    serde_json::json!({"repo":repo,"baseBranch":format!("refs/remotes/origin/{branch}")}),
                ),
            ),
            Self::ReviewBase {
                repo,
                number,
                gitlab: true,
            } => (
                "worktree.resolveMrBase",
                Some(serde_json::json!({"repo":repo,"mrIid":number})),
            ),
            Self::ReviewBase {
                repo,
                number,
                gitlab: false,
            } => (
                "worktree.resolvePrBase",
                Some(serde_json::json!({"repo":repo,"prNumber":number})),
            ),
            Self::GitDraftModels { worktree } => (
                "git.discoverCommitMessageModels",
                Some(serde_json::json!({"worktree":worktree,"agentId":"ollama"})),
            ),
            Self::GitDraft {
                worktree,
                base,
                generation_id,
                stream,
            } => {
                let method = if base.is_some() {
                    "git.generatePullRequestFields"
                } else {
                    "git.generateCommitMessage"
                };
                (
                    method,
                    Some(
                        serde_json::json!({"worktree":worktree,"generationId":generation_id,"base":base,"stream":stream}),
                    ),
                )
            }
            Self::GitCancelDraft {
                worktree,
                review,
                generation_id,
            } => {
                let method = if review {
                    "git.cancelGeneratePullRequestFields"
                } else {
                    "git.cancelGenerateCommitMessage"
                };
                (
                    method,
                    Some(serde_json::json!({"worktree":worktree,"generationId":generation_id})),
                )
            }
            Self::Git {
                worktree,
                operation,
            } => operation.rpc(worktree),
            Self::References { worktree } => (
                "reference.list",
                Some(serde_json::json!({"worktree":worktree})),
            ),
            Self::FindReferences {
                query,
                repo,
                worktree,
                archived,
                limit,
            } => {
                let mut p =
                    serde_json::json!({"query":query,"includeArchived":archived,"limit":limit});
                if let Some(v) = repo {
                    p["repo"] = v.into();
                }
                if let Some(v) = worktree {
                    p["worktree"] = v.into();
                }
                ("reference.find", Some(p))
            }
            Self::EnvironmentDoctor { path } => {
                ("environment.doctor", Some(serde_json::json!({"path":path})))
            }
            Self::ChatAttachmentPreview { path } => (
                "agentSessionAttachment.read",
                Some(serde_json::json!({"path":path})),
            ),
            Self::ChatAttachmentRange {
                path,
                offset,
                length,
                snapshot,
            } => {
                let mut p = serde_json::json!({"path":path,"offset":offset,"length":length});
                if let Some(v) = snapshot {
                    p["expectedSnapshot"] = v.into();
                }
                ("agentSessionAttachment.readTextChunk", Some(p))
            }
            Self::AutomaticWorkStatus => ("runtime.automaticWork.status", None),
            Self::AutomaticWorkResume => ("runtime.automaticWork.resume", None),
            Self::ProbePortPage {
                host,
                port,
                protocol,
            } => (
                "workspacePorts.probePage",
                Some(serde_json::json!({"host":host,"port":port,"protocol":protocol})),
            ),
            Self::WorkspacePorts { repo } => {
                let mut params = serde_json::json!({});
                if let Some(repo) = repo {
                    params["repoId"] = repo.into();
                }
                ("workspacePorts.scan", Some(params))
            }
            Self::WorkspacePortStop { repo, pid, port } => {
                let mut params = serde_json::json!({"pid":pid,"port":port});
                if let Some(id) = repo {
                    params["repoId"] = id.into();
                }
                ("workspacePorts.kill", Some(params))
            }
            Self::WorkspaceHostPortStop {
                worktree,
                execution_host_id,
                pid,
                port,
            } => (
                "workspacePorts.killHost",
                Some(
                    serde_json::json!({"worktree":worktree,"executionHostId":execution_host_id,"pid":pid,"port":port}),
                ),
            ),
            Self::WorkspaceHostPorts { worktree } => (
                "workspacePorts.scanHost",
                Some(serde_json::json!({"worktree":worktree})),
            ),
            Self::ActivityStats => ("stats.summary", None),
            Self::HostMemory => ("diagnostics.memory", None),
            Self::SessionResume {
                file_path,
                agent,
                session_id,
            } => {
                let mut params =
                    serde_json::json!({"agent":agent,"filePath":file_path,"codexHome":null});
                if let Some(id) = session_id {
                    params["sessionId"] = id.into();
                }
                ("aiVault.prepareSessionResume", Some(params))
            }
            Self::RemoveImport {
                file_path,
                agent,
                session_id,
                version,
            } => {
                let mut params =
                    serde_json::json!({"agent":agent,"filePath":file_path,"version":version});
                if let Some(id) = session_id {
                    params["sessionId"] = id.into();
                }
                ("aiVault.deleteSession", Some(params))
            }
            Self::SessionHandoff { params, prompts } => (
                if prompts {
                    "aiVault.prepareSessionHandoffPrompt"
                } else {
                    "aiVault.prepareSessionHandoff"
                },
                Some(params),
            ),
            Self::ListSessions(params) => ("aiVault.listSessions", Some(params)),
            Self::SearchSessions(params) => ("aiVault.searchSessions", Some(params)),
            Self::SessionSearchStatus => ("aiVault.searchStatus", Some(serde_json::json!({}))),
            Self::SetSessionSearchEnabled(enabled) => (
                "aiVault.setSearchEnabled",
                Some(serde_json::json!({"enabled":enabled})),
            ),
            Self::SessionTitles { agent, ids } => {
                let requests = ids
                    .iter()
                    .map(|id| serde_json::json!({"agent":agent,"sessionId":id}))
                    .collect::<Vec<_>>();
                (
                    "aiVault.resolveSessionTitles",
                    Some(serde_json::json!({"requests":requests})),
                )
            }
            Self::BrowseServerDir { path } => (
                "files.browseServerDir",
                Some(serde_json::json!({"path":path})),
            ),
            Self::DeclareAccount(params) => ("host.declareAccount", Some(params)),
            Self::DeclareClient { id } => (
                "host.declareClient",
                Some(serde_json::json!({"clientInstanceId":id})),
            ),
            Self::PeerDesktops { id } => (
                "host.peerDesktops",
                Some(if let Some(v) = id {
                    serde_json::json!({"clientInstanceId":v})
                } else {
                    serde_json::json!({})
                }),
            ),
            Self::HostPlatform => ("host.platform", None),
            Self::AgentModels(request) => request.into_rpc(),
            Self::AutoName(request) => request.into_rpc(),
            Self::Preflight { force } => {
                ("preflight.check", Some(serde_json::json!({"force":force})))
            }
            Self::GitlabDiagnoseAuth => ("gitlab.diagnoseAuth", Some(serde_json::json!({}))),
            Self::InstalledAgents {
                worktree_id,
                repo_id,
                worktree_host_id,
            } => {
                let mut params = serde_json::json!({});
                for (key, value) in [
                    ("worktreeId", worktree_id),
                    ("repoId", repo_id),
                    ("worktreeHostId", worktree_host_id),
                ] {
                    if let Some(value) = value {
                        params[key] = value.into();
                    }
                }
                ("preflight.installedAgents", Some(params))
            }
            Self::RefreshWorkspaceAgents { scope, report } => {
                let mut params = serde_json::json!(scope);
                if report || params.as_object().is_some_and(|obj| !obj.is_empty()) {
                    params["includePathReport"] = report.into();
                }
                params["userInitiated"] = true.into();
                ("preflight.refreshAgents", Some(params))
            }
            Self::DetectReviewProvider { repo } => (
                "hostedReview.detectProvider",
                Some(serde_json::json!({"repo":repo})),
            ),
            Self::GithubRepoIssueSource { repo, preference } => {
                let mut p = serde_json::json!({"repo":repo,"repoHostId":"local"});
                if let Some(value) = preference {
                    p["preference"] = value.into()
                }
                ("github.repoIssueSource", Some(p))
            }
            Self::DetectWorkspaceAgents(scope) => {
                ("preflight.detectAgents", Some(serde_json::json!(scope)))
            }
            Self::DetectAgents { refresh: true } => (
                "preflight.refreshAgents",
                Some(serde_json::json!({"userInitiated":true})),
            ),
            Self::DetectAgents { refresh: false } => ("preflight.detectAgents", None),
            Self::ProjectLaunchContext { repo } => (
                "preflight.detectAgents",
                Some(serde_json::json!({"project":{"repo":repo}})),
            ),
            Self::HostPwshAvailable => ("host.pwsh.isAvailable", None),
            Self::HostGitBashAvailable => ("host.gitBash.isAvailable", None),
            Self::HostWslAvailable => ("host.wsl.isAvailable", None),
            Self::HostWslDistros => ("host.wsl.listDistros", None),
            Self::HostTerminalCapabilities => ("ruca.host.terminalCapabilities", None),
            Self::RemoteTerminalCapabilities { target } => (
                "preflight.detectRemoteWindowsTerminalCapabilities",
                Some(serde_json::json!({"connectionId":target})),
            ),
            Self::RemoteAgents { target } => (
                "preflight.detectRemoteAgents",
                Some(serde_json::json!({"connectionId":target})),
            ),
            Self::SshBrowseDir { target, path } => (
                "ssh.browseDir",
                Some(serde_json::json!({"targetId":target,"dirPath":path})),
            ),
            Self::SshState { target } => {
                ("ssh.getState", Some(serde_json::json!({"targetId":target})))
            }
            Self::SshAdd { target, address } => (
                "ssh.addTarget",
                Some(serde_json::json!({"target":ssh_address::editable_fields(&address,&target)})),
            ),
            Self::SshUpdateAddress {
                target,
                address,
                label,
            }
            | Self::SshUpdateLabel {
                target,
                address,
                label,
            } => (
                "ssh.updateTarget",
                Some(serde_json::json!({"targetId":target,
                    "target":ssh_address::editable_fields(&address, &label)})),
            ),
            Self::SshRemove { target } => (
                "ssh.removeTarget",
                Some(serde_json::json!({"targetId":target})),
            ),
            Self::SshConnect { target } => {
                ("ssh.connect", Some(serde_json::json!({"targetId":target})))
            }
            Self::SshTargets => ("ssh.listEditableTargets", None),
            Self::SshRemovedTargetLabels => ("ssh.listRemovedTargetLabels", None),
            Self::SshTargetSummaries => ("ssh.listTargetSummaries", None),
            Self::DefaultCreateParent => ("repo.defaultCreateParent", None),
            Self::GitAvailable => ("repo.gitAvailable", None),
            Self::RepoClone {
                url,
                destination,
                folder_name,
            } => {
                let mut p = serde_json::json!({"url":url,"destination":destination});
                if let Some(name) = folder_name {
                    p["folderName"] = name.into()
                }
                ("repo.clone", Some(p))
            }
            Self::RepoCheckCloneTarget {
                url,
                destination,
                folder_name,
            } => {
                let mut params = serde_json::json!({"url":url,"destination":destination});
                if let Some(name) = folder_name {
                    params["folderName"] = serde_json::json!(name);
                }
                ("repo.checkCloneTarget", Some(params))
            }
            Self::RepoCreate {
                parent_path,
                name,
                folder,
            } => (
                "repo.create",
                Some(
                    serde_json::json!({"parentPath":parent_path,"name":name,"kind":if folder {"folder"}else{"git"}}),
                ),
            ),
            Self::RepoAdd {
                path,
                folder,
                display_name,
            } => {
                let mut params =
                    serde_json::json!({"path":path, "kind":if folder {"folder"} else {"git"}});
                if let Some(name) = display_name {
                    params["displayName"] = name.into();
                }
                ("repo.add", Some(params))
            }
            Self::RepoSetupScriptImports { selector } => (
                "repo.setupScriptImports",
                Some(serde_json::json!({"repo":selector})),
            ),
            Self::RepoWriteIssueCommand { selector, content } => (
                "repo.issueCommandWrite",
                Some(serde_json::json!({"repo":selector,"content":content})),
            ),
            Self::RepoHookSource {
                selector,
                check,
                source,
            } => {
                let mut args = serde_json::json!({"repo":selector,"createSource":source});
                if check {
                    args["wakeWslDistro"] = true.into();
                }
                (
                    if check {
                        "repo.hooksCheck"
                    } else {
                        "repo.hooks"
                    },
                    Some(args),
                )
            }
            Self::RepoHooks { selector, check } => (
                if check {
                    "repo.hooksCheck"
                } else {
                    "repo.hooks"
                },
                Some(serde_json::json!({"repo":selector})),
            ),
            Self::PhysicalArchive {
                worktree,
                restore: false,
            } => (
                "worktree.archive",
                Some(serde_json::json!({"worktree":worktree,"hostId":"local"})),
            ),
            Self::PhysicalArchive {
                worktree,
                restore: true,
            } => (
                "worktree.restore",
                Some(
                    serde_json::json!({"worktree":worktree,"hostId":"local","setupDecision":"skip"}),
                ),
            ),
            Self::RemoveGrantedWorktree(worktree) => (
                "worktree.rm",
                Some(
                    serde_json::json!({"worktree":worktree,"hostId":"local","force":false,"deleteBranch":false,"runHooks":false,"allowFailedArchiveHook":false,"allowUnverifiedPtyStop":false,"waitForBackgroundRemoval":true}),
                ),
            ),
            Self::CreateGrantedWorktree {
                repo,
                name,
                base,
                parent,
                no_parent,
                context,
            } => {
                let mut value = serde_json::json!(context);
                value["repo"] = repo.into();
                value["name"] = name.into();
                value["noParent"] = no_parent.into();
                if let Some(base) = base {
                    value["baseBranch"] = base.into()
                }
                if let Some(parent) = parent {
                    value["parentWorktree"] = parent.into()
                }
                ("worktree.create", Some(value))
            }
            Self::WorktreeResolveCallerParent(context) => (
                "worktree.resolveCallerParent",
                Some(serde_json::json!(context)),
            ),
            Self::RepoHidden { repo, hidden } => (
                "repo.setHidden",
                Some(serde_json::json!({"repo":repo,"hidden":hidden,"repoHostId":"local"})),
            ),
            Self::RepoReorder(ids) => ("repo.reorder", Some(serde_json::json!({"orderedIds":ids}))),
            Self::RepoUnregister(repo) => ("repo.rm", Some(serde_json::json!({"repo":repo}))),
            Self::WorktreeActivate(worktree) => (
                "worktree.activate",
                Some(serde_json::json!({"worktree":worktree,"notifyClients":false})),
            ),
            Self::WorktreeSet(fields) => ("worktree.set", Some(serde_json::json!(fields))),
            Self::WorktreeOrder(ids) => (
                "worktree.persistSortOrder",
                Some(serde_json::json!({"orderedIds":ids,"hostIds":vec!["local";ids.len()]})),
            ),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::Skills(_) => {
                unreachable!("skill requests use the connection-bound transfer protocol")
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::ClipboardImage(_) => {
                unreachable!("clipboard images use connection-bound uploads")
            }
            Self::ReleaseImage(path) => (
                "ruca.clipboard.release",
                Some(serde_json::json!({"path":path})),
            ),
            Self::Agent(command) => command.rpc(),
            Self::AgentAccounts(command) => command.rpc(),
            Self::ChatList => ("ruca.agentSession.sharedChats", Some(serde_json::json!({}))),
            Self::ChatRecovery => ("agentSession.restartResumable", Some(serde_json::json!({}))),
            Self::ChatCreate(None) => ("agentSession.createSupport", Some(serde_json::json!({}))),
            Self::ChatCreate(Some(slot)) => (
                "agentSession.create",
                Some(serde_json::json!({"slot":slot})),
            ),
            Self::Chat(request) => request.into_rpc(),
            Self::Run(request) => request.into_rpc(),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::RunMail(request) => request.into_rpc(),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::AgentActivity(request) => request.into_rpc(),
            Self::Schedule(command) => command.rpc(),
            Self::Google(command) => command.rpc(),
            Self::Managed(command) => command.rpc(),
            Self::Plugin(command) => command.rpc(),
            Self::BotAdmin(command) => command.rpc(),
            Self::BotTools(request) => request.into_rpc(),
            Self::Bot(command) => command.rpc(),
            Self::Webhook(command) => match command {
                WebhookCommand::Delete { hook } => {
                    ("webhooks.delete", Some(serde_json::json!({"hookId":hook})))
                }
                WebhookCommand::Sample { hook, operation_id } => (
                    "webhooks.sample",
                    Some(serde_json::json!({"hookId":hook,"operationId":operation_id})),
                ),
                WebhookCommand::Call { hook, call } => (
                    "webhooks.call",
                    Some(serde_json::json!({"hookId":hook,"callId":call})),
                ),
                WebhookCommand::Check {
                    hook,
                    text_contains,
                    filters,
                } => {
                    let mut params = serde_json::json!({"hookId":hook});
                    if let Some(v) = filters {
                        params["filters"] = v;
                    }
                    if let Some(text) = text_contains {
                        params["filters"] = serde_json::json!({"textContains":text});
                    }
                    ("webhooks.check", Some(params))
                }
                WebhookCommand::List { bot } => {
                    ("webhooks.list", Some(serde_json::json!({"botId":bot})))
                }
                WebhookCommand::Card { hook } => {
                    ("webhooks.card", Some(serde_json::json!({"hookId":hook})))
                }
                WebhookCommand::Calls { hook } => {
                    ("webhooks.calls", Some(serde_json::json!({"hookId":hook})))
                }
                WebhookCommand::Pause { hook } => (
                    "webhooks.pause",
                    Some(serde_json::json!({"hookId":hook,"paused":true})),
                ),
                WebhookCommand::Resume { hook } => (
                    "webhooks.pause",
                    Some(serde_json::json!({"hookId":hook,"paused":false})),
                ),
            },
            Self::WorktreeLineageList => ("worktree.lineageList", None),
            Self::RetiredWorktreeNames { repo } => (
                "worktree.listRetiredNames",
                Some(serde_json::json!({"repo":repo})),
            ),
            Self::DetectedWorktrees { repo } => (
                "worktree.detectedList",
                Some(serde_json::json!({"repo": repo})),
            ),
            Self::PreviewNestedRemoval { worktree } => (
                "worktree.previewNestedRemoval",
                Some(serde_json::json!({"worktree":worktree})),
            ),
            Self::ProjectGroupScanNested { path } => (
                "projectGroup.scanNested",
                Some(serde_json::json!({"path":path})),
            ),
            Self::ProjectGroupImportNested {
                parent_path,
                group_name,
                project_paths,
                mode,
            } => (
                "projectGroup.importNested",
                Some(
                    serde_json::json!({"parentPath":parent_path,"groupName":group_name,"projectPaths":project_paths,"mode":mode}),
                ),
            ),
            Self::ProjectGroups => ("projectGroup.list", None),
            Self::ProjectGroupMove {
                repo,
                group_id,
                order,
            } => {
                let mut p = serde_json::json!({"repo":repo,"groupId":group_id});
                if let Some(order) = order {
                    p["order"] = order.into();
                }
                ("projectGroup.moveProject", Some(p))
            }
            Self::ProjectGroupCreate {
                name,
                parent_group_id,
                parent_path,
                created_from,
            } => {
                let mut params = serde_json::json!({"name":name,"parentGroupId":parent_group_id});
                if let Some(path) = parent_path {
                    params["parentPath"] = path.into();
                }
                if let Some(origin) = created_from {
                    params["createdFrom"] = origin.into();
                }
                ("projectGroup.create", Some(params))
            }
            Self::ProjectGroupDelete { id } => (
                "projectGroup.delete",
                Some(serde_json::json!({"groupId":id})),
            ),
            Self::ProjectGroupHooks { id, background } => (
                "projectGroup.checkHooks",
                Some(serde_json::json!({"groupId":id,"background":background})),
            ),
            Self::ProjectGroupUpdate { id, updates } => (
                "projectGroup.update",
                Some(serde_json::json!({"groupId":id,"updates":updates})),
            ),
            Self::ProjectGroupUpdateMany { mutations } => (
                "projectGroup.updateMany",
                Some(serde_json::json!({"mutations":mutations})),
            ),
            Self::RepoIssueCommand { selector } => (
                "repo.issueCommandRead",
                Some(serde_json::json!({"repo":selector})),
            ),
            Self::RepoSetBaseRef { selector, name } => (
                "repo.setBaseRef",
                Some(serde_json::json!({"repo":selector,"ref":name})),
            ),
            Self::GithubFieldOptions {
                owner,
                repo,
                host,
                seed_logins,
            } => {
                let mut p = serde_json::json!({"owner":owner,"repo":repo});
                if let Some(h) = host {
                    p["host"] = h.into();
                }
                let method = if let Some(seeds) = seed_logins {
                    p["seedLogins"] = serde_json::json!(seeds);
                    "github.project.listAssignableUsersBySlug"
                } else {
                    "github.project.listLabelsBySlug"
                };
                (method, Some(p))
            }
            Self::RepoGithubLogin { repo, binding } => (
                "repo.update",
                Some(serde_json::json!({"repo":repo,"updates":{"ghAccount":binding}})),
            ),
            Self::GithubBindableAccounts {
                repo,
                refresh_capability,
            } => (
                "github.listBindableAccounts",
                Some(serde_json::json!({"repo":repo,"refreshCapability":refresh_capability})),
            ),
            Self::GithubValidateAccount { repo, host, user } => (
                "github.validateAccountBinding",
                Some(serde_json::json!({"repo":repo,"host":host,"user":user})),
            ),
            Self::GithubProjectsAccessible { host } => {
                let mut params = serde_json::json!({});
                if let Some(h) = host {
                    params["host"] = h.into();
                }
                ("github.project.listAccessible", Some(params))
            }
            Self::GithubProjectCell { cell, value } => {
                let mut p =
                    serde_json::to_value(cell).expect("serializable project field selector");
                if let Some(value) = value {
                    p["value"] = value;
                    ("github.project.updateItemField", Some(p))
                } else {
                    ("github.project.clearItemField", Some(p))
                }
            }
            Self::GithubProjectTable(mut p) => {
                // Older hosts ignore empty optional strings. A single space explicitly requests a filter with no terms.
                if p.query_override.as_deref() == Some("") {
                    p.query_override = Some(" ".into());
                }
                (
                    "github.project.viewTable",
                    Some(serde_json::to_value(p).expect("serializable project table")),
                )
            }
            Self::GithubChange(request) => request.into_rpc(),
            Self::Github(request) => request.into_rpc(),
            Self::GithubProjectViews(p) => (
                "github.project.listViews",
                Some(serde_json::to_value(p).expect("serializable view list request")),
            ),
            Self::GithubProjectResolveRef(p) => (
                "github.project.resolveRef",
                Some(serde_json::to_value(p).expect("serializable reference request")),
            ),
            Self::GithubUpdateIssueType {
                owner,
                repo,
                host,
                number,
                type_id,
            } => {
                let mut p = serde_json::json!({"owner":owner,"repo":repo,"number":number,"issueTypeId":type_id});
                if let Some(h) = host {
                    p["host"] = h.into();
                }
                ("github.project.updateIssueTypeBySlug", Some(p))
            }
            Self::GithubIssueTypes { owner, repo, host } => {
                let mut p = serde_json::json!({"owner":owner,"repo":repo});
                if let Some(h) = host {
                    p["host"] = h.into();
                }
                ("github.project.listIssueTypesBySlug", Some(p))
            }
            Self::HostedReviewForBranch(p) => (
                "hostedReview.forBranch",
                Some(serde_json::to_value(p).expect("serializable branch fields")),
            ),
            Self::HostedReviewEligibility(p) => (
                "hostedReview.getCreationEligibility",
                Some(serde_json::to_value(p).expect("serializable eligibility fields")),
            ),
            Self::HostedReviewCreate {
                repo,
                worktree,
                provider,
                base,
                head,
                title,
                body,
                draft,
                use_template,
            } => {
                let mut p = serde_json::json!({"repo":repo,"provider":provider,"base":base,"title":title,"draft":draft,"useTemplate":use_template});
                if let Some(v) = head {
                    p["head"] = v.into();
                }
                if let Some(v) = worktree {
                    p["worktree"] = v.into();
                }
                if let Some(v) = body {
                    p["body"] = v.into();
                }
                ("hostedReview.create", Some(p))
            }
            Self::HostedReviewCreateStacked {
                repo,
                worktree,
                provider,
                base,
                head,
                title,
                body,
                draft,
                use_template,
            } => {
                let mut p = serde_json::json!({"repo":repo,"provider":provider,"base":base,"head":head,"title":title,"draft":draft,"useTemplate":use_template});
                if let Some(v) = worktree {
                    p["worktree"] = v.into();
                }
                if let Some(v) = body {
                    p["body"] = v.into();
                }
                ("hostedReview.createStacked", Some(p))
            }
            Self::GithubPrMergeQueue {
                selector,
                number,
                sha,
                pr_repo,
            } => {
                let mut p = serde_json::json!({"repo":selector,"prNumber":number});
                if let Some(s) = sha {
                    p["headSha"] = s.into();
                }
                if let Some(r) = pr_repo {
                    p["prRepo"] = r;
                }
                ("github.prMergeQueueStatus", Some(p))
            }
            Self::GitlabListIssues {
                repo,
                state,
                page,
                limit,
                assignee,
            } => (
                "gitlab.listIssues",
                Some(present_gitlab_fields(
                    serde_json::json!({ "repo":repo,"state":state,"page":page,"limit":limit,"assignee":assignee }),
                )),
            ),
            Self::GitlabListMrs {
                repo,
                state,
                page,
                per_page,
                query,
                involvement,
            } => (
                "gitlab.listMRs",
                Some(present_gitlab_fields(
                    serde_json::json!({ "repo":repo,"state":state,"page":page,"perPage":per_page,"query":query,"involvement":involvement }),
                )),
            ),
            Self::GitlabListWorkItems {
                repo,
                state,
                page,
                per_page,
                query,
            } => (
                "gitlab.listWorkItems",
                Some(present_gitlab_fields(
                    serde_json::json!({ "repo":repo,"state":state,"page":page,"perPage":per_page,"query":query }),
                )),
            ),
            Self::GitlabAddComment {
                repo,
                target,
                reference,
                body,
            } => {
                let (method, field, iid) = match target {
                    GitlabCommentTarget::Inline(iid, at) => {
                        let mut input = serde_json::json!({"body":body,"path":at.file,"line":at.line,"baseSha":at.base_sha,"startSha":at.start_sha,"headSha":at.head_sha});
                        if let Some(old) = at.old_file {
                            input["oldPath"] = old.into();
                        }
                        return (
                            "gitlab.addMRInlineComment",
                            Some(
                                serde_json::json!({"repo":repo,"iid":iid,"input":input,"projectRef":reference}),
                            ),
                        );
                    }
                    GitlabCommentTarget::Issue(n) => ("gitlab.addIssueComment", "number", n),
                    GitlabCommentTarget::MergeRequest(n) => ("gitlab.addMRComment", "iid", n),
                };
                let mut p = serde_json::json!({"repo":repo,"projectRef":reference,"body":body});
                p[field] = iid.into();
                (method, Some(p))
            }
            Self::GitlabTodos {
                repo,
                done,
                page,
                limit,
            } => (
                "gitlab.todos",
                Some(serde_json::json!({"repo":repo,"done":done,"page":page,"limit":limit})),
            ),
            Self::GitlabJobTrace {
                repo,
                job_id,
                offset,
                log_excerpt,
            } => (
                "gitlab.jobTrace",
                Some(
                    serde_json::json!({"repo":repo,"jobId":job_id,"offset":offset,"logExcerpt":log_excerpt}),
                ),
            ),
            Self::GitlabRetryJob {
                repo,
                job_id,
                pipeline_id,
            } => (
                "gitlab.retryJob",
                Some(serde_json::json!({"repo":repo,"jobId":job_id,"pipelineId":pipeline_id})),
            ),
            Self::GitlabRateLimit { host, force } => (
                "gitlab.rateLimit",
                Some(serde_json::json!({"host":host,"force":force})),
            ),
            Self::GitlabListLabels(repo) => {
                ("gitlab.listLabels", Some(serde_json::json!({"repo":repo})))
            }
            Self::GitlabListAssignableUsers(repo) => (
                "gitlab.listAssignableUsers",
                Some(serde_json::json!({"repo":repo})),
            ),
            Self::GitlabUpdateMr {
                repo,
                reference,
                iid,
                updates,
            } => (
                "gitlab.updateMR",
                Some(
                    serde_json::json!({"repo":repo,"projectRef":reference,"iid":iid,"updates":updates}),
                ),
            ),
            Self::GitlabCreateIssue {
                repo, title, body, ..
            } => (
                "gitlab.createIssue",
                Some(serde_json::json!({"repo":repo,"title":title,"body":body})),
            ),
            Self::GitlabUpdateIssue {
                repo,
                reference,
                number,
                updates,
            } => (
                "gitlab.updateIssue",
                Some(
                    serde_json::json!({"repo":repo,"projectRef":reference,"number":number,"updates":updates}),
                ),
            ),
            Self::GitlabMergeMr {
                repo,
                reference,
                iid,
                squash,
                expected,
            } => {
                let mut params = serde_json::json!({"repo":repo,"projectRef":reference,"iid":iid,"method":if squash {"squash"} else {"merge"}});
                if let Some(head) = expected {
                    params["expectedHeadSha"] = head.into();
                }
                ("gitlab.mergeMR", Some(params))
            }
            Self::GitlabUpdateMrState {
                repo,
                reference,
                iid,
                closed,
            } => (
                "gitlab.updateMRState",
                Some(
                    serde_json::json!({"repo":repo,"projectRef":reference,"iid":iid,"state":if closed {"closed"} else {"opened"}}),
                ),
            ),
            Self::GitlabUpdateMrReviewers {
                repo,
                reference,
                iid,
                reviewer_ids,
            } => (
                "gitlab.updateMRReviewers",
                Some(
                    serde_json::json!({"repo":repo,"projectRef":reference,"iid":iid,"reviewerIds":reviewer_ids}),
                ),
            ),
            Self::GitlabResolveMrDiscussion {
                repo,
                reference,
                iid,
                discussion_id,
                resolved,
            } => (
                "gitlab.resolveMRDiscussion",
                Some(
                    serde_json::json!({"repo":repo,"projectRef":reference,"iid":iid,"discussionId":discussion_id,"resolved":resolved}),
                ),
            ),
            Self::GitlabWorkItemDetails {
                repo,
                reference,
                kind,
                iid,
                include,
                viewer,
            } => {
                let mut p = serde_json::json!({"repo":repo,"projectRef":reference,"type":kind,"iid":iid,"includeReviewDetails":include});
                if let Some(v) = viewer {
                    p["markViewerComments"] = v.into();
                }
                ("gitlab.workItemDetails", Some(p))
            }
            Self::GitlabWorkItemByPath {
                repo,
                host,
                path,
                kind,
                iid,
            } => (
                "gitlab.workItemByPath",
                Some(
                    serde_json::json!({"repo":repo,"host":host,"path":path,"type":kind,"iid":iid}),
                ),
            ),
            Self::GithubPrChecks {
                selector,
                number,
                sha,
                pr_repo,
                no_cache,
                user_refresh,
                reason,
            } => {
                let mut p = serde_json::json!({"repo":selector,"prNumber":number});
                if let Some(s) = sha {
                    p["headSha"] = s.into();
                }
                if let Some(r) = pr_repo {
                    p["prRepo"] = r;
                }
                if no_cache {
                    p["noCache"] = true.into();
                }
                if user_refresh {
                    p["userRefresh"] = true.into();
                }
                if let Some(r) = reason {
                    p["reason"] = r.into();
                }
                ("github.prChecks", Some(p))
            }
            Self::GithubPrCheckDetails {
                selector,
                check_run,
                workflow_run,
                check_name,
                url,
                pr_repo,
            } => {
                let mut p = serde_json::json!({"repo":selector});
                if let Some(id) = check_run {
                    p["checkRunId"] = id.into();
                }
                if let Some(id) = workflow_run {
                    p["workflowRunId"] = id.into();
                }
                if let Some(n) = check_name {
                    p["checkName"] = n.into();
                }
                if let Some(u) = url {
                    p["url"] = u.into();
                }
                if let Some(r) = pr_repo {
                    p["prRepo"] = r;
                }
                ("github.prCheckDetails", Some(p))
            }
            Self::CleanupRun { request_id, .. } => (
                "workspaceCleanup.runNow",
                Some(serde_json::json!({"requestId":request_id,"trigger":"cli"})),
            ),
            Self::CleanupReport => ("workspaceCleanup.report", None),
            Self::CleanupScan(params) => ("workspaceCleanup.scan", Some(params)),
            Self::CleanupCached => ("workspaceCleanup.getCachedScan", None),
            Self::CleanupChatHistoryUsage => ("workspaceCleanup.orcaChatHistoryDiskUsage", None),
            Self::CleanupOldChats => (cleanup::OLD_CHATS, None),
            Self::RestartImpact => (restart_impact::METHOD, Some(serde_json::json!({}))),
            Self::McpServers(request) => request.into_rpc(),
            Self::TaskFolderStatus(request) => request.into_rpc(),
            Self::TaskFolderMemberDiff(request) => request.into_rpc(),
            Self::WorkspaceSpace(command) => command.into_rpc(),
            Self::HostPathsExist {
                worktree,
                paths,
                files_only,
            } => (
                "files.hostPathsExist",
                Some(serde_json::json!({"worktree":worktree,"paths":paths,"filesOnly":files_only})),
            ),
            Self::CleanupPreview { params, .. } => ("workspaceCleanup.preview", Some(params)),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::Quick { repo, mutation } => {
                let mut p = serde_json::json!({});
                if let Some(repo) = repo {
                    p["repo"] = repo.into();
                }
                if let Some(change) = mutation {
                    p["mutation"] = serde_json::json!(change);
                    ("settings.updateTerminalQuickCommands", Some(p))
                } else {
                    ("settings.getTerminalQuickCommands", Some(p))
                }
            }
            Self::AgentSettings(None) => ("settings.getAgentLaunch", Some(serde_json::json!({}))),
            Self::AgentSettings(Some(change)) => (
                "settings.mutateAgentLaunch",
                Some(serde_json::json!(change)),
            ),
            Self::Usage(query) => (
                "usage.call",
                Some(serde_json::json!({"method":usage::METHOD,"params":query})),
            ),
            Self::WorktreePs {
                limit,
                snapshot,
                after,
                delta,
                include_agent_wait,
            } => {
                let mut p = serde_json::json!({});
                if let Some(limit) = limit {
                    p["limit"] = limit.into();
                }
                if snapshot || after.is_some() {
                    p["afterSnapshotId"] = serde_json::json!(after);
                }
                if delta {
                    p["acceptRowDelta"] = true.into();
                }
                if include_agent_wait {
                    p["includeAgentWait"] = true.into();
                }
                ("worktree.ps", Some(p))
            }
            Self::RepoSearchRefs {
                selector,
                query,
                limit,
                remote,
            } => {
                let mut p = serde_json::json!({"repo":selector,"query":query});
                if let Some(limit) = limit {
                    p["limit"] = limit.into();
                }
                if remote {
                    p["namespace"] = "remote".into();
                }
                ("repo.searchRefs", Some(p))
            }
            Self::RepoBaseRefDefault { selector } => (
                "repo.baseRefDefault",
                Some(serde_json::json!({"repo":selector})),
            ),
            Self::RepoSaveSparsePreset {
                selector,
                id,
                name,
                directories,
            } => {
                let mut p =
                    serde_json::json!({"repo":selector, "name":name, "directories":directories});
                if let Some(id) = id {
                    p["id"] = serde_json::json!(id);
                }
                ("repo.saveSparsePreset", Some(p))
            }
            Self::RepoRemoveSparsePreset { selector, id } => (
                "repo.removeSparsePreset",
                Some(serde_json::json!({"repo":selector,"presetId":id})),
            ),
            Self::RepoSparsePresets { selector } => (
                "repo.sparsePresets",
                Some(serde_json::json!({"repo":selector})),
            ),
            Self::Repository { selector } => {
                ("repo.show", Some(serde_json::json!({"repo":selector})))
            }
            Self::Worktree { selector } => (
                "worktree.show",
                Some(serde_json::json!({"worktree":selector,"matchFolderWorkspaces":true})),
            ),
            Self::Terminals {
                worktree,
                limit,
                preview,
            } => {
                let mut p = serde_json::json!({"includePreview":preview});
                if let Some(w) = worktree {
                    p["worktree"] = w.into()
                }
                if let Some(n) = limit {
                    p["limit"] = n.into()
                }
                ("terminal.list", Some(p))
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Self::TerminalFileWrite { .. } => {
                unreachable!("terminal file grants must be resolved on this connection")
            }
            Self::TerminalFile {
                worktree,
                terminal,
                path,
                ..
            } => (
                "files.resolveTerminalPath",
                Some(serde_json::json!({"worktree":worktree,"terminal":terminal,"pathText":path})),
            ),
            Self::TerminalResolveActive {
                worktree,
                require_unambiguous,
            } => {
                let mut p = serde_json::json!({});
                if let Some(w) = worktree {
                    p["worktree"] = w.into();
                }
                if require_unambiguous {
                    p["requireUnambiguous"] = true.into();
                }
                ("terminal.resolveActive", Some(p))
            }
            Self::TerminalRestore { worktree, source } => (
                "terminal.create",
                Some(serde_json::json!({"worktree":worktree,"rucaRestoreSource":source})),
            ),
            Self::TerminalCreate {
                worktree,
                mutation_id,
            } => (
                "terminal.create",
                Some(serde_json::json!({"worktree":worktree,"clientMutationId":mutation_id})),
            ),
            Self::TerminalRecovery { worktree, terminal } => (
                "ruca.terminal.recoveryStatus",
                Some(serde_json::json!({"worktree":worktree, "terminal":terminal})),
            ),
            Self::TerminalRecoverPane {
                worktree_id,
                terminal,
            } => (
                "terminal.recoverPane",
                Some(serde_json::json!({
                    "paneKey":format!("{terminal}:{terminal}"),
                    "worktreeId":worktree_id,
                    "expectedTerminal":terminal
                })),
            ),
            Self::WorktreeSleep {
                worktree,
                action,
                mark_chats_asleep,
            } => {
                let mut params =
                    serde_json::json!({"worktree":worktree,"markChatsAsleep":mark_chats_asleep});
                let method = match action {
                    SleepAction::Preview => "ruca.worktree.sleepPreview",
                    SleepAction::Apply(id) => {
                        params["approval"] = id.to_string().into();
                        "worktree.sleep"
                    }
                    SleepAction::Cancel(id) => {
                        params["approval"] = id.to_string().into();
                        "ruca.worktree.sleepCancel"
                    }
                };
                (method, Some(params))
            }
            Self::TerminalStop { worktree, approval } => match approval {
                None => (
                    "ruca.terminal.stopPreview",
                    Some(serde_json::json!({"worktree":worktree})),
                ),
                Some(approval) => (
                    "terminal.stop",
                    Some(serde_json::json!({"worktree":worktree,"approval":approval})),
                ),
            },
            Self::TerminalStopExact {
                worktree,
                terminal,
                target_only,
            } => (
                "terminal.stopExact",
                Some(
                    serde_json::json!({"worktree":worktree,"expectedPtyIds":[terminal],"targetOnly":target_only,"keepHistory":true}),
                ),
            ),
            Self::TerminalResolveIdentity { terminal } => (
                "terminal.resolveIdentity",
                Some(serde_json::json!({"terminal":terminal})),
            ),
            Self::TerminalInspectProcess {
                terminal,
                scan_children,
            } => (
                "terminal.inspectProcess",
                Some(
                    serde_json::json!({"terminal":terminal,"expectedIncarnationId":terminal,"scanChildProcesses":scan_children}),
                ),
            ),
            Self::TerminalAgentStatus(terminal) => (
                "terminal.agentStatus",
                Some(serde_json::json!({"terminal":terminal})),
            ),
            Self::TerminalWait {
                terminal,
                timeout_ms,
            } => (
                "terminal.wait",
                Some(serde_json::json!({"terminal":terminal,"for":"exit","timeoutMs":timeout_ms})),
            ),
            Self::TerminalLimit => ("terminalDaemon.limit", None),
            Self::TerminalSetLimit {
                max_terminals,
                daemon_nonce,
            } => (
                "terminalDaemon.setLimit",
                Some(serde_json::json!({"maxTerminals":max_terminals,"daemonNonce":daemon_nonce})),
            ),
            Self::TerminalScrollback {
                worktree,
                reference,
            } => (
                "session.readTerminalScrollback",
                Some(serde_json::json!({"worktree":worktree,"ref":reference})),
            ),
            Self::TerminalShow { terminal } => (
                "terminal.show",
                Some(serde_json::json!({"terminal":terminal})),
            ),
            Self::TerminalRead {
                terminal,
                cursor,
                limit,
                screen,
            } => {
                let mut p = serde_json::json!({"terminal":terminal});
                if let Some(n) = cursor {
                    p["cursor"] = n.into()
                }
                if let Some(n) = limit {
                    p["limit"] = n.into()
                }
                if screen {
                    p["screen"] = true.into()
                }
                ("terminal.read", Some(p))
            }
            Self::TerminalControl {
                terminal, action, ..
            } => {
                let mut p =
                    serde_json::json!({"terminal":terminal, "expectedIncarnationId":terminal});
                match action {
                    TerminalControl::ResetInputModes => ("terminal.resetInputModes", Some(p)),
                    TerminalControl::Send {
                        text,
                        enter,
                        interrupt,
                    } => {
                        if let Some(text) = text {
                            p["text"] = text.into();
                        }
                        p["enter"] = enter.into();
                        p["interrupt"] = interrupt.into();
                        ("terminal.send", Some(p))
                    }
                    TerminalControl::Resize { client, size } => {
                        p["clientId"] = client.into();
                        if let Some((rows, cols)) = size {
                            p["mode"] = "mobile-fit".into();
                            p["rows"] = rows.into();
                            p["cols"] = cols.into();
                        } else {
                            p["mode"] = "restore".into();
                        }
                        ("terminal.resizeForClient", Some(p))
                    }
                    TerminalControl::GuardedFit { owner, rows, cols } => {
                        p["clientId"] = owner.to_string().into();
                        p["rucaGuarded"] = true.into();
                        p["mode"] = "mobile-fit".into();
                        p["rows"] = rows.into();
                        p["cols"] = cols.into();
                        ("terminal.resizeForClient", Some(p))
                    }
                    TerminalControl::RestoreFit { owner, generation } => {
                        p["owner"] = owner.to_string().into();
                        p["generation"] = generation.to_string().into();
                        ("terminal.restoreFit", Some(p))
                    }
                }
            }
            Self::File {
                operation,
                worktree,
                relative_path,
            } => {
                let allow_missing =
                    matches!(&operation, FileOperation::WriteOrRestoreIfUnchanged { .. });
                let classify = matches!(
                    &operation,
                    FileOperation::ReadDirWithLinkTypes { .. }
                        | FileOperation::ReadDirThroughLinks { classify: true, .. }
                );
                let through = matches!(
                    &operation,
                    FileOperation::ReadThroughLinks
                        | FileOperation::StatThroughLinks
                        | FileOperation::ReadDirThroughLinks { .. }
                );
                let mut params =
                    serde_json::json!({"worktree":worktree,"relativePath":relative_path});
                if through {
                    params["resolveSymlinks"] = true.into();
                }
                let method = match operation {
                    FileOperation::Delete { expected_signature } => {
                        if let Some(signature) = expected_signature {
                            params["diskPrecondition"] =
                                serde_json::json!({"expectedSignature":signature});
                        }
                        "files.delete"
                    }
                    FileOperation::Transfer {
                        kind,
                        destination,
                        expected_signature,
                    } => {
                        let (method, from, to) = match kind {
                            FileTransfer::Copy => (
                                "files.copy",
                                "sourceRelativePath",
                                "destinationRelativePath",
                            ),
                            FileTransfer::Rename => {
                                ("files.rename", "oldRelativePath", "newRelativePath")
                            }
                        };
                        params = serde_json::json!({"worktree":worktree, from:relative_path, to:destination});
                        if let Some(signature) = expected_signature {
                            params["diskPrecondition"] =
                                serde_json::json!({"expectedSignature":signature});
                        }
                        method
                    }
                    FileOperation::Format { content } => {
                        params["content"] = content.into();
                        "files.formatText"
                    }
                    FileOperation::DeleteDirectory => {
                        params["recursive"] = true.into();
                        "ruca.files.deleteDirectory"
                    }
                    FileOperation::RenameDirectory { destination } => {
                        params = serde_json::json!({"worktree":worktree,"oldRelativePath":relative_path,"newRelativePath":destination});
                        "ruca.files.renameDirectory"
                    }
                    FileOperation::CopyDirectory { destination } => {
                        params = serde_json::json!({"worktree":worktree,"sourceRelativePath":relative_path,"destinationRelativePath":destination});
                        "ruca.files.copyDirectory"
                    }
                    FileOperation::CreateFile => "files.createFile",
                    FileOperation::CreateDir => "files.createDir",
                    FileOperation::CreateDirNoClobber => "files.createDirNoClobber",
                    FileOperation::ReadChunk { offset, length } => {
                        params["offset"] = offset.into();
                        params["length"] = length.into();
                        "files.readChunk"
                    }
                    FileOperation::ReadPreview => "files.readPreview",
                    FileOperation::ReadChatImage => {
                        params = serde_json::json!({"worktree":worktree,"path":relative_path});
                        "files.readChatImage"
                    }
                    FileOperation::DocPreview {
                        entry,
                        implicit_root,
                        authorized_roots,
                        range,
                    } => {
                        params["entryRelativePath"] = entry.into();
                        params["implicitRootRelativePath"] = implicit_root.into();
                        params["authorizedRootRelativePaths"] = authorized_roots.into();
                        if let Some((offset, length, media)) = range {
                            params["offset"] = offset.into();
                            params["length"] = length.into();
                            params["media"] = media.into();
                            "files.readDocPreviewChunk"
                        } else {
                            "files.readDocPreview"
                        }
                    }
                    FileOperation::Search(options) => {
                        params["query"] = options.query.into();
                        params["caseSensitive"] = options.case_sensitive.into();
                        params["wholeWord"] = options.whole_word.into();
                        params["useRegex"] = options.use_regex.into();
                        if let Some(v) = options.include_pattern {
                            params["includePattern"] = v.into();
                        }
                        if let Some(v) = options.exclude_pattern {
                            params["excludePattern"] = v.into();
                        }
                        if let Some(v) = options.max_results {
                            params["maxResults"] = v.into();
                        }
                        "files.search"
                    }
                    FileOperation::SearchPaths {
                        query,
                        limit,
                        quick_open,
                        include_ignored,
                        exclude,
                    } => {
                        params["query"] = query.into();
                        params["limit"] = limit.into();
                        if quick_open {
                            params["mode"] = "quick-open".into();
                        }
                        params["includeIgnored"] = include_ignored.into();
                        params["excludePaths"] = exclude.into();
                        "files.searchPaths"
                    }
                    FileOperation::List => "files.list",
                    FileOperation::ListAll {
                        max_results,
                        include_ignored,
                        exclude,
                        candidates,
                    } => {
                        if let Some(v) = max_results {
                            params["maxResults"] = v.into();
                        }
                        params["includeIgnored"] = include_ignored.into();
                        params["excludePaths"] = exclude.into();
                        if let Some(paths) = candidates {
                            params["candidatePaths"] = paths.into();
                        }
                        "files.listAll"
                    }
                    FileOperation::ListMarkdownDocuments => "files.listMarkdownDocuments",
                    FileOperation::PathsExist(paths) => {
                        params["relativePaths"] = paths.into();
                        "files.pathsExist"
                    }
                    FileOperation::Read | FileOperation::ReadThroughLinks => "files.read",
                    FileOperation::Stat | FileOperation::StatThroughLinks => "files.stat",
                    FileOperation::DiskSignature => "ruca.files.diskSignature",
                    FileOperation::WriteIfUnchanged {
                        content,
                        expected_signature,
                    }
                    | FileOperation::WriteOrRestoreIfUnchanged {
                        content,
                        expected_signature,
                    } => {
                        params["content"] = content.into();
                        params["diskPrecondition"] = serde_json::json!({"expectedSignature":expected_signature,"requireLosslessUtf8":true});
                        if allow_missing {
                            params["diskPrecondition"]["allowMissing"] = true.into();
                        }
                        "files.writeIfUnchanged"
                    }
                    FileOperation::ReadDir { limit, after }
                    | FileOperation::ReadDirWithLinkTypes { limit, after }
                    | FileOperation::ReadDirThroughLinks { limit, after, .. } => {
                        if classify {
                            params["followSymlinks"] = true.into();
                        }
                        if let Some(n) = limit {
                            params["limit"] = n.into()
                        }
                        if let Some((name, is_directory)) = after {
                            params["after"] =
                                serde_json::json!({"name":name,"isDirectory":is_directory});
                        }
                        "files.readDir"
                    }
                };
                (method, Some(params))
            }
        }
    }
}

pub async fn inspect(offer: Offer, request: impl Into<RuntimeRequest>) -> Result<Value> {
    let request = request.into();
    tokio::time::timeout(request.query_timeout(15), async {
        let mut conn = Connection::open(offer, true).await?;
        conn.request(request).await
    })
    .await
    .context("Runtime request timed out")?
}

struct Connection<S = MaybeTlsStream<TcpStream>> {
    socket: WebSocketStream<S>,
    channel: Session,
    token: String,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
async fn send_rpc<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Connection<S>,
    id: &str,
    method: &str,
    params: Value,
) -> Result<()> {
    let payload = rpc_request(id, method, &conn.token, Some(params));
    let frame = conn.channel.seal_text(&payload.to_string())?;
    tokio::time::timeout(
        Duration::from_secs(10),
        conn.socket.send(Message::text(frame)),
    )
    .await??;
    Ok(())
}

impl Connection {
    async fn open(offer: Offer, cli: bool) -> Result<Self> {
        let config = config();
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (socket, _) = connect_async_with_config(offer.endpoint.as_str(), Some(config), true)
            .await
            .map_err(|error| {
                let message = "Could not establish a WebSocket connection with the host";
                match error {
                    SocketError::Io(io) => {
                        anyhow::Error::new(std::io::Error::new(io.kind(), message))
                    }
                    _ => anyhow!(message),
                }
            })?;
        Connection::handshake(socket, offer, cli).await
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    async fn handshake(socket: WebSocketStream<S>, offer: Offer, cli: bool) -> Result<Self> {
        Self::handshake_for(socket, offer, cli, Transport::Direct).await
    }
    async fn handshake_for(
        mut socket: WebSocketStream<S>,
        offer: Offer,
        cli: bool,
        transport: Transport<'_>,
    ) -> Result<Self> {
        let client = ClientHandshake::start(offer.key, transport)?;
        socket
            .send(Message::text(client.hello().to_string()))
            .await?;
        let ready = text(&mut socket).await?;
        ensure!(ready.len() <= 16 * 1024, "Unexpected handshake frame");
        let mut channel = client.accept_ready(&serde_json::from_str(&ready)?)?;
        socket
            .send(Message::text(channel.seal_token_auth(&offer.token, cli)?))
            .await?;
        channel.accept_token_auth(&text(&mut socket).await?)?;

        Ok(Self {
            socket,
            channel,
            token: offer.token,
        })
    }

    async fn request(&mut self, request: RuntimeRequest) -> Result<Value> {
        let id = match &request {
            RuntimeRequest::GitlabCreateIssue { id, .. } => *id,
            RuntimeRequest::TerminalControl {
                request_id: Some(id),
                ..
            } => *id,
            _ => uuid::Uuid::new_v4(),
        };
        if let RuntimeRequest::CleanupPreview { unsaved, .. }
        | RuntimeRequest::CleanupRun { unsaved, .. } = &request
            && !unsaved.is_empty()
        {
            let report = self
                .call(
                    "workspaceCleanup.reportUnsavedEditors",
                    Some(serde_json::json!({"reporterId":"ruca-cli","worktreeIds":unsaved})),
                )
                .await?;
            if report["result"]["recorded"] != true {
                return Ok(report);
            }
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let RuntimeRequest::Skills(request) = request {
            return self.skills(*request).await;
        }
        let approval = match &request {
            RuntimeRequest::CleanupRun { .. } | RuntimeRequest::CleanupReport => Some((
                cleanup::ARCHIVE,
                "The host has not approved logical cleanup archives",
            )),
            RuntimeRequest::LinearChange(q) => Some((
                if matches!(q.command, linear_change::Command::Context { .. }) {
                    linear_change::READ
                } else {
                    linear_change::WRITE
                },
                "This Linear request was not enabled",
            )),
            RuntimeRequest::JiraTasks(request) => Some((
                match request.command {
                    jira_tasks::Command::Image { .. } => jira_tasks::IMAGE,
                    jira_tasks::Command::Summarize { .. } | jira_tasks::Command::Cancel { .. } => {
                        jira_tasks::SUMMARY
                    }
                    _ => jira_tasks::CAPABILITY,
                },
                "The host did not enable this Jira operation",
            )),
            RuntimeRequest::GithubChange(request) => Some((
                if matches!(request.command, github_change::Command::Upload { .. }) {
                    github_change::IMAGE
                } else {
                    github_change::CAPABILITY
                },
                "Host did not approve GitHub changes",
            )),
            RuntimeRequest::Github(request) => Some((
                request.capability(),
                "Host did not share this GitHub operation",
            )),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            RuntimeRequest::ClipboardImage(_) => Some((
                ruca_transport::catalog::CLIPBOARD_IMAGE_UPLOAD,
                "Host did not enable temporary image uploads",
            )),
            RuntimeRequest::ReleaseImage(_) => Some((
                ruca_transport::catalog::CLIPBOARD_IMAGE_UPLOAD,
                "Host did not enable temporary image uploads",
            )),
            RuntimeRequest::Git {
                operation: GitOperation::Discard { .. },
                ..
            } => Some((
                "ruca.git.discard.v1",
                "This host has not approved any working file resets",
            )),
            RuntimeRequest::Git {
                operation:
                    GitOperation::CompleteMerge
                    | GitOperation::SequencerContinue { .. }
                    | GitOperation::AbortMerge { .. }
                    | GitOperation::AbortRebase { .. }
                    | GitOperation::SequencerAbort { .. }
                    | GitOperation::InspectRebase
                    | GitOperation::ContinueRebase { .. },
                ..
            } => Some((
                ruca_transport::catalog::GIT_SEQUENCE,
                "Host did not approve completing or aborting this Git operation",
            )),
            RuntimeRequest::LocalBaseSync(_) => Some((
                local_base_sync::CAPABILITY,
                "Host did not approve local base branch sync",
            )),
            RuntimeRequest::GitCommitAction { .. } => Some((
                ruca_transport::catalog::APPROVED_COMMIT_ACTION,
                "Host did not approve a reviewed cherry-pick or revert",
            )),
            RuntimeRequest::GitAdvance { .. } => Some((
                "ruca.git.advance.v1",
                "Host did not approve advancing this checkout",
            )),
            RuntimeRequest::GitFetch { .. }
            | RuntimeRequest::WorktreePrefetch { .. }
            | RuntimeRequest::ReviewBase { .. } => Some((
                "ruca.git.fetchHead.v1",
                "Host did not approve remote head retrieval",
            )),
            RuntimeRequest::GitDraftModels { .. }
            | RuntimeRequest::GitDraft { .. }
            | RuntimeRequest::GitCancelDraft { .. } => Some((
                "ruca.git.drafts.v1",
                "Host did not approve local model drafts",
            )),
            RuntimeRequest::GitlabTodos { .. } => {
                Some(("ruca.gitlab.todos.v1", "Host does not share project to-dos"))
            }
            RuntimeRequest::GitlabJobTrace { .. } => Some((
                "ruca.gitlab.jobTrace.v1",
                "Host does not share GitLab job logs",
            )),
            RuntimeRequest::GitlabRetryJob { .. } => Some((
                "ruca.gitlab.retryJob.v1",
                "Host did not authorize GitLab job retries",
            )),
            RuntimeRequest::RepoHidden { .. } | RuntimeRequest::RepoReorder(_) => Some((
                "ruca.repo.presentation.v1",
                "Host did not enable project visibility and ordering changes",
            )),
            RuntimeRequest::RepoUnregister(_) => Some((
                "ruca.repo.unregister.v1",
                "Host did not enable project removal",
            )),
            RuntimeRequest::WorktreeActivate(_) => Some((
                "ruca.worktree.select.v1",
                "Host did not enable workspace selection",
            )),
            RuntimeRequest::TerminalSetLimit { .. } => Some((
                "ruca.terminal.setLimit.v1",
                "Host did not enable changes to terminal limits",
            )),
            RuntimeRequest::TerminalControl {
                action: TerminalControl::GuardedFit { .. } | TerminalControl::RestoreFit { .. },
                ..
            } => Some((GUARDED_FIT, "Host does not support guarded terminal fits")),
            RuntimeRequest::TerminalControl {
                action: TerminalControl::ResetInputModes,
                ..
            } => Some((
                "terminal.resetInputModes.v1",
                "Host did not enable terminal input mode resets",
            )),
            RuntimeRequest::TerminalScrollback { .. } => Some((
                "ruca.terminal.scrollback.v1",
                "Host did not enable shared terminal scrollback",
            )),
            RuntimeRequest::HostPathsExist { .. } => {
                Some((HOST_PATHS, "Host has not enabled absolute path checks"))
            }
            RuntimeRequest::FolderShow(_) => {
                Some((FOLDER_SHOW, "Host does not share folder records by ID"))
            }
            RuntimeRequest::PeerWorker(federation::Action::Read, _) => Some((
                federation::LIVE,
                "Host does not share live peer worker answers",
            )),
            RuntimeRequest::PeerWorker(action, _) if action.is_relay() => {
                Some((federation::RELAY, "Host does not share peer worker mail"))
            }
            RuntimeRequest::PeerWorker(..) => Some((
                federation::CAPABILITY,
                "Host does not approve remote workers",
            )),
            RuntimeRequest::PeerMailExchange(..) => Some((
                PEER_MAIL_REPLIES,
                "This host does not support peer mailbox replies",
            )),
            RuntimeRequest::AutoName(_) => Some((
                auto_name::CAPABILITY,
                "Host does not grant automatic workspace naming",
            )),
            RuntimeRequest::DetectReviewProvider { .. } => Some((
                REVIEW_PROVIDER,
                "Host does not share review provider detection",
            )),
            RuntimeRequest::GithubRepoIssueSource { .. } => Some((
                GITHUB_ISSUE_SOURCE,
                "Host does not share the GitHub issue source",
            )),
            RuntimeRequest::AgentModels(_) => Some((
                preflight::CAPABILITY,
                "Host does not share workspace agent models",
            )),
            RuntimeRequest::Agent(command) => Some((
                command.capability(),
                "The runtime has not enabled the selected agent operation",
            )),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            RuntimeRequest::Quick { mutation, .. } => Some((
                if mutation.is_some() {
                    settings::QUICK_EDIT
                } else {
                    settings::QUICK_READ
                },
                "The runtime has not approved this quick command operation",
            )),
            RuntimeRequest::AgentSettings(change) => Some((
                if change.is_some() {
                    settings::EDIT
                } else {
                    settings::READ
                },
                "The runtime does not grant this agent preference operation",
            )),
            RuntimeRequest::McpServers(command) => Some(command.capability()),
            RuntimeRequest::RestartImpact => Some((
                restart_impact::CAPABILITY,
                "Host does not share restart impact",
            )),
            RuntimeRequest::TaskFolderStatus(_) => {
                Some((TASK_FOLDER_STATUS, "Host does not share task folder status"))
            }
            RuntimeRequest::TaskFolderMemberDiff(_) => {
                Some((TASK_FOLDER_DIFF, "Host does not share task folder changes"))
            }
            RuntimeRequest::CleanupChatHistoryUsage => Some((
                cleanup::CHAT_HISTORY_USAGE,
                "Host does not share chat history disk usage",
            )),
            RuntimeRequest::CleanupOldChats => Some((
                cleanup::OLD_CHAT_INVENTORY,
                "Host does not share the old chat inventory",
            )),
            RuntimeRequest::CleanupCached => {
                Some((cleanup::SCANS, "Host does not offer cached cleanup reviews"))
            }
            RuntimeRequest::WorkspaceSpace(_) => Some((
                workspace_space::CAPABILITY,
                "The host does not share workspace disk usage",
            )),
            RuntimeRequest::Usage(_) => Some((
                usage::CAPABILITY,
                "The runtime has not shared workspace usage",
            )),
            RuntimeRequest::AgentAccounts(_) => Some((
                agent_accounts::CAPABILITY,
                "Host has not shared named provider accounts",
            )),
            RuntimeRequest::ChatList => {
                Some((agent_chat::SHARED, "Host does not list shared native chats"))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::HandoffStatus {}) =>
            {
                Some((
                    agent_chat::HANDOFF,
                    "Host does not share native chat status",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::McpStatus { .. }) =>
            {
                Some((
                    agent_chat::MCP_STATUS,
                    "Host does not share saved MCP status",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::ReadTurn { .. }) =>
            {
                Some((
                    agent_chat::SHARED,
                    "Host does not share selected native chat turns",
                ))
            }
            RuntimeRequest::Chat(request) if request.command.has_files() => Some((
                agent_chat::FILES,
                "This host has not enabled file copies for a controlled chat",
            )),
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::ContinuationContext { .. }
                ) =>
            {
                Some((
                    agent_chat::EXCERPT,
                    "Host does not share conversation excerpts",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::CurrentRequests { .. }) =>
            {
                Some((
                    agent_chat::CURRENT_REQUESTS,
                    "Host has not shared interactive requests",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::SendRecorded { .. }
                        | agent_chat::Command::EarlierOperations { .. }
                ) =>
            {
                Some((
                    agent_chat::OPERATIONS,
                    "Host has not shared native chat message receipts",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::Find { .. }) =>
            {
                Some((
                    agent_chat::FIND,
                    "The host does not support native chat Find",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::SendAll { .. }) =>
            {
                Some((
                    agent_chat::QUEUE_BATCH,
                    "Host does not support sending a reviewed queue as one turn",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(request.command, agent_chat::Command::AsyncQuestions {}) =>
            {
                Some((
                    agent_chat::ASYNC_QUESTIONS,
                    "Host has not shared asynchronous Codex questions",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::SkipAsyncQuestions { .. }
                ) =>
            {
                Some((
                    agent_chat::SKIP_ASYNC_QUESTIONS,
                    "Host does not allow skipping asynchronous Codex questions",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::Questions {}
                        | agent_chat::Command::RespondToQuestion { .. }
                ) =>
            {
                Some((
                    agent_chat::QUESTIONS,
                    "Host has not shared interactive questions",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::Approvals {}
                        | agent_chat::Command::RespondToApproval { .. }
                ) =>
            {
                Some((
                    agent_chat::APPROVALS,
                    "Host has not shared interactive approvals",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::PauseQueue { .. }
                        | agent_chat::Command::ResumeQueue { .. }
                ) =>
            {
                Some((
                    agent_chat::QUEUE_DELIVERY,
                    "This runtime does not offer versioned queue delivery changes",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::Hold { .. }
                        | agent_chat::Command::Edit {
                            edit_id: Some(_),
                            ..
                        }
                        | agent_chat::Command::Remove {
                            edit_id: Some(_),
                            ..
                        }
                ) =>
            {
                Some((
                    agent_chat::QUEUE_HOLD,
                    "This host does not support queue edit holds",
                ))
            }
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::Rename { .. } | agent_chat::Command::RegenerateName { .. }
                ) =>
            {
                Some((
                    agent_chat::TITLE,
                    "This host does not offer conversation title changes",
                ))
            }
            RuntimeRequest::SessionResume { .. } => Some((
                ruca_transport::catalog::SESSION_RESUME,
                "Host did not share prepared resume arguments",
            )),
            RuntimeRequest::RemoveImport { .. } => Some((
                ruca_transport::catalog::REMOVE_IMPORT,
                "Host did not approve removal of an imported copy",
            )),
            RuntimeRequest::Chat(q)
                if matches!(
                    q.command,
                    agent_chat::Command::Commands {} | agent_chat::Command::ClearContext { .. }
                ) =>
            {
                Some((
                    agent_chat::CONTEXT,
                    "Host did not enable versioned chat commands",
                ))
            }
            RuntimeRequest::Chat(q) if matches!(q.command, agent_chat::Command::Close { .. }) => {
                Some((
                    agent_chat::CLOSE,
                    "Host did not enable closing a structured turn",
                ))
            }
            RuntimeRequest::ChatRecovery => Some((
                agent_chat::CONTINUE,
                "The host has not enabled chat continuation",
            )),
            RuntimeRequest::Chat(request)
                if matches!(
                    request.command,
                    agent_chat::Command::Continue { .. }
                        | agent_chat::Command::Resume { .. }
                        | agent_chat::Command::Dismiss { .. }
                ) =>
            {
                Some((
                    agent_chat::CONTINUE,
                    "The host has not enabled chat continuation",
                ))
            }
            RuntimeRequest::ChatCreate(_) => Some((
                agent_chat::CREATE,
                "The host did not approve conversation creation",
            )),
            RuntimeRequest::Chat(_) => Some((
                agent_chat::CAPABILITY,
                "Host did not advertise Ruca chat access",
            )),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            RuntimeRequest::RunMail(request) => Some((
                request.capability(),
                "Host did not enable this run mailbox operation",
            )),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            RuntimeRequest::AgentActivity(request) => Some((
                request.capability(),
                "Host did not share this activity operation",
            )),
            RuntimeRequest::Run(request) => {
                use orchestration::Command::*;
                Some((
                    match request.command {
                        Dispatch { .. }
                        | DispatchShow { .. }
                        | RequestShow { .. }
                        | SessionWorkers { .. }
                        | Outcome { .. } => orchestration::HANDOFF,
                        Transcript { .. } => orchestration::TRANSCRIPT,
                        Coordinate { .. } => orchestration::COORDINATE,
                        CoordinatorStatus { .. } => orchestration::COORDINATOR_STATUS,
                        Brief { .. } => orchestration::BRIEF,
                        PartyLocation { .. } => orchestration::LOCATION,
                        PartyOpen { .. } => orchestration::PARTY_OPEN,
                        WorkerAutoClose { .. }
                        | WorkerKeepOpen { .. }
                        | WorkerRetain { .. }
                        | WorkerRelease { .. }
                        | WorkerAbandon { .. } => orchestration::LIFECYCLE,
                        _ => orchestration::CAPABILITY,
                    },
                    "The runtime does not share this run operation",
                ))
            }
            RuntimeRequest::Schedule(command)
                if matches!(command.as_ref(), schedules::Command::CancelRun { .. }) =>
            {
                Some((
                    schedules::CANCEL_RUN,
                    "Host did not authorize cancellation of a scheduled run",
                ))
            }
            RuntimeRequest::Schedule(_) => Some((
                schedules::CAPABILITY,
                "The host does not share bot schedules",
            )),
            RuntimeRequest::Managed(command) => Some((
                command.capability(),
                "This host has not shared the selected backend operation",
            )),
            RuntimeRequest::Google(_) => Some((
                google::CAPABILITY,
                "The host has not enabled Google Workspace access",
            )),
            RuntimeRequest::Plugin(cmd)
                if matches!(
                    cmd.as_ref(),
                    plugins::Command::CatalogList { .. }
                        | plugins::Command::CatalogAdd { .. }
                        | plugins::Command::CatalogRemove { .. }
                ) =>
            {
                Some((plugins::CATALOG, "The host does not share plugin catalogs"))
            }
            RuntimeRequest::Plugin(cmd)
                if matches!(cmd.as_ref(), plugins::Command::Panel { .. }) =>
            {
                Some((
                    plugins::PANELS,
                    "The host does not share static plugin panels",
                ))
            }
            RuntimeRequest::Plugin(_) => Some((
                plugins::CAPABILITY,
                "The runtime has not shared plugin access",
            )),
            RuntimeRequest::BotTools(_) => Some((
                bot_tools::CAPABILITY,
                "The host has not shared selected Composio tools",
            )),
            RuntimeRequest::BotAdmin(action)
                if matches!(**action, bot_admin::Command::DeleteEmptyBot { .. }) =>
            {
                Some((
                    bot_admin::REMOVE_EMPTY,
                    "Host did not approve unused bot removal",
                ))
            }
            RuntimeRequest::Bot(action) if matches!(**action, bots::Command::NewSession { .. }) => {
                Some((
                    bots::START_SESSION,
                    "Host did not enable blank bot sessions",
                ))
            }
            RuntimeRequest::Bot(action) if matches!(**action, bots::Command::OpenChat { .. }) => {
                Some((
                    bots::OPEN_CHAT,
                    "Host does not share existing bot chats by ID",
                ))
            }
            RuntimeRequest::Bot(action) if matches!(**action, bots::Command::TidyUp { .. }) => {
                Some((
                    bots::TIDY_UP,
                    "Host does not share bot memory tidy-up status",
                ))
            }
            RuntimeRequest::BotAdmin(_) => Some((
                bot_admin::CAPABILITY,
                "The host has not shared bot profiles or group administration",
            )),
            RuntimeRequest::Bot(action)
                if matches!(**action, bots::Command::SendRunAgain { .. }) =>
            {
                Some((
                    bots::SEND_RUN_AGAIN,
                    "Host did not approve sending this bot run again",
                ))
            }
            RuntimeRequest::Bot(request)
                if matches!(**request, bots::Command::RenameThread { .. }) =>
            {
                Some((
                    bots::RENAME_THREAD,
                    "Host did not approve this bot thread rename",
                ))
            }
            RuntimeRequest::Bot(request) if matches!(**request, bots::Command::TurnRows { .. }) => {
                Some((bots::TURN_ROWS, "Host did not share group delivery rows"))
            }
            RuntimeRequest::Bot(request) if matches!(**request, bots::Command::ChatTree { .. }) => {
                Some((
                    bots::CHAT_TREE,
                    "Host did not share the selected bot's chat tree",
                ))
            }
            RuntimeRequest::Bot(request)
                if matches!(**request, bots::Command::OwnerReassign { .. }) =>
            {
                Some((
                    bots::OWNER_REASSIGN,
                    "Host does not grant task reassignment",
                ))
            }
            RuntimeRequest::Bot(request)
                if matches!(**request, bots::Command::OwnerMark { .. }) =>
            {
                Some((
                    bots::OWNER_MARK,
                    "Host does not grant bot task activity changes",
                ))
            }
            RuntimeRequest::Bot(_) => {
                Some((bots::CAPABILITY, "Host did not advertise Ruca bot sharing"))
            }
            RuntimeRequest::RepoClone { .. } => Some((
                ruca_transport::catalog::APPROVED_REPO_CLONE,
                "Host did not approve repository cloning",
            )),
            RuntimeRequest::RepoCheckCloneTarget { .. } => Some((
                ruca_transport::catalog::APPROVED_CLONE_CHECK,
                "Destination did not advertise operator-approved clone target checks",
            )),
            RuntimeRequest::RepoCreate { .. } => Some((
                ruca_transport::catalog::APPROVED_REPO_CREATE,
                "Destination did not advertise operator-approved project creation",
            )),
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            RuntimeRequest::TerminalFileWrite { .. } => Some((
                ruca_transport::catalog::TERMINAL_TEXT_EDIT,
                "The owner did not approve terminal file edits",
            )),
            RuntimeRequest::TerminalFile { .. } => Some((
                ruca_transport::catalog::APPROVED_TERMINAL_LINKS,
                "The destination has no owner-approved terminal file links",
            )),
            RuntimeRequest::RepoAdd { .. } => Some((
                ruca_transport::catalog::APPROVED_REPO_ADD,
                "Destination did not advertise operator-approved project registration",
            )),
            RuntimeRequest::RepoHookSource { .. } => Some((
                ruca_transport::catalog::SOURCE_HOOKS,
                "Host did not advertise read-only local revision hook inspection",
            )),
            RuntimeRequest::RepoHooks { .. } => Some((
                ruca_transport::catalog::CHECKOUT_HOOKS,
                "Host did not advertise read-only checkout hook inspection",
            )),
            RuntimeRequest::TerminalRestore { .. } => Some((
                ruca_transport::catalog::APPROVED_LEGACY_RESTORE,
                "Host did not advertise the selected operator-approved provider restore",
            )),
            RuntimeRequest::TerminalRecovery { .. } => Some((
                ruca_transport::catalog::TERMINAL_RECOVERY,
                "Host did not share a terminal recovery status",
            )),
            RuntimeRequest::TerminalRecoverPane { .. } => Some((
                ruca_transport::catalog::RECOVER_TERMINAL_PANE,
                "Host did not approve any terminal panes for recovery",
            )),
            RuntimeRequest::WorktreeSleep { .. } => Some((
                ruca_transport::catalog::WORKTREE_SLEEP,
                "Host did not approve workspace sleep",
            )),
            RuntimeRequest::TerminalStop { .. } => Some((
                ruca_transport::catalog::APPROVED_TERMINAL_SET_STOP,
                "Host did not approve a terminal group stop",
            )),
            RuntimeRequest::TerminalCreate { .. } => Some((
                ruca_transport::catalog::APPROVED_TERMINAL_CREATE,
                "Host did not advertise an operator-approved PTY launch",
            )),
            RuntimeRequest::SshAdd { .. } => Some((
                ruca_transport::catalog::APPROVED_SSH_ADD,
                "Host did not advertise approved SSH target registration",
            )),
            RuntimeRequest::SshUpdateAddress { .. } => Some((
                ruca_transport::catalog::APPROVED_SSH_MOVE,
                "Host did not advertise approved SSH address changes",
            )),
            RuntimeRequest::SshUpdateLabel { .. } => Some((
                ruca_transport::catalog::APPROVED_SSH_LABEL,
                "Host did not advertise an operator-approved SSH label change",
            )),
            RuntimeRequest::SshRemove { .. } => Some((
                ruca_transport::catalog::APPROVED_SSH_REMOVE,
                "Host did not advertise an operator-approved SSH registration removal",
            )),
            RuntimeRequest::SshBrowseDir { .. } => Some((
                ruca_transport::catalog::APPROVED_SSH_BROWSE,
                "Host did not advertise an operator-approved SSH directory browser",
            )),
            RuntimeRequest::SshConnect { .. } => Some((
                ruca_transport::catalog::APPROVED_SSH_CONNECT,
                "Host did not advertise an operator-approved SSH target",
            )),
            _ => None,
        };
        if let Some((required, message)) = approval {
            let status = self.call(Query::Status.method(), None).await?;
            ensure!(
                status["ok"] == true
                    && status["result"]["capabilities"]
                        .as_array()
                        .is_some_and(|caps| caps.iter().any(|c| c == required)),
                "{message}"
            );
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let RuntimeRequest::ClipboardImage(bytes) = request {
            return self.clipboard_image(&bytes).await;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let RuntimeRequest::TerminalFileWrite {
            worktree,
            terminal,
            path,
            expected_sha256,
            content,
        } = request
        {
            return self
                .write_terminal_text(worktree, terminal, path, &expected_sha256, &content)
                .await;
        }
        if let RuntimeRequest::TerminalFile {
            worktree,
            terminal,
            path,
            view,
            offset,
            length,
        } = request
        {
            return self
                .terminal_file(worktree, terminal, path, view, offset, length)
                .await;
        }
        let (method, params) = request.rpc();
        let scope = if method == "git.bulkStage" {
            params
                .as_ref()
                .and_then(|p| p["scope"].as_str())
                .map(str::to_owned)
        } else {
            None
        };
        let reply = self.call_with_id(method, params, id).await?;
        if let Some(scope) = scope
            && reply["ok"] == true
        {
            ensure!(
                reply["result"]["stagedScope"].as_str() == Some(&scope),
                "The host did not confirm the requested stage scope"
            );
        }
        if method == "ssh.listEditableTargets" && reply["error"]["code"] == "method_not_found" {
            // Earlier ruca hosts returned saved endpoints through the legacy target list.
            return self.call("ssh.listTargets", None).await;
        }
        Ok(reply)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    async fn write_terminal_text(
        &mut self,
        worktree: String,
        terminal: uuid::Uuid,
        path: String,
        expected: &str,
        content: &str,
    ) -> Result<Value> {
        use ring::digest::{SHA256, digest};
        ensure!(
            expected.len() == 64
                && expected
                    .bytes()
                    .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v)),
            "Choose the SHA-256 from the original terminal file"
        );
        ensure!(
            content.len() <= 128 * 1024 && !content.contains('\0'),
            "Choose UTF-8 text up to 128 KiB without NUL bytes"
        );
        let resolved = self
            .terminal_file(
                worktree.clone(),
                terminal,
                path,
                TerminalFileView::Resolve,
                None,
                None,
            )
            .await?;
        if resolved["ok"] != true {
            return Ok(resolved);
        }
        let target = &resolved["result"]["openTarget"];
        ensure!(
            target["kind"] == "absolute-file"
                && target["readOnly"] == false
                && target["sha256"] == expected
                && target["absolutePath"].is_string()
                && target["absolutePath"] == resolved["result"]["absolutePath"],
            "Check the selected terminal file, edit permission and expected SHA-256"
        );
        let grant: uuid::Uuid = serde_json::from_value(target["grantId"].clone())?;
        let new_sha: String = digest(&SHA256, content.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let reply = self
            .call(
                "files.writeTerminalArtifact",
                Some(serde_json::json!({"worktree":worktree,"grantId":grant,
            "absolutePath":target["absolutePath"],"expectedSha256":expected,"content":content})),
            )
            .await
            .context("Terminal edit response unavailable. Check the file before another edit")?;
        if reply["ok"] == true && reply["result"]["ok"] != false {
            ensure!(
                reply["result"]["ok"] == true
                    && reply["result"]["bytesWritten"] == content.len()
                    && reply["result"]["sha256"] == new_sha,
                "Check the terminal file before retrying. The receipt was incomplete"
            );
        }
        Ok(reply)
    }
    async fn terminal_file(
        &mut self,
        worktree: String,
        terminal: uuid::Uuid,
        path: String,
        view: TerminalFileView,
        offset: Option<u64>,
        length: Option<u32>,
    ) -> Result<Value> {
        ensure!(
            view == TerminalFileView::Chunk || (offset.is_none() && length.is_none()),
            "Ranges apply only to the chunk view"
        );
        let resolved = self
            .call(
                "files.resolveTerminalPath",
                Some(serde_json::json!({"worktree":worktree,"terminal":terminal,"pathText":path})),
            )
            .await?;
        if resolved["ok"] != true || view == TerminalFileView::Resolve {
            return Ok(resolved);
        }
        let target = &resolved["result"]["openTarget"];
        let (inside, mut params) = match target["kind"].as_str() {
            Some("worktree-file") => {
                let relative = target["relativePath"]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 4096
                            && s.split(['/', '\\']).all(|c| !matches!(c, "" | "." | ".."))
                    })
                    .context("Invalid terminal worktree file")?;
                (
                    true,
                    serde_json::json!({"worktree":worktree,"relativePath":relative}),
                )
            }
            Some("absolute-file") => {
                let absolute = target["absolutePath"]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 4096 && resolved["result"]["absolutePath"] == *s
                    })
                    .context("Invalid terminal artifact path")?;
                let id = uuid::Uuid::parse_str(
                    target["grantId"]
                        .as_str()
                        .context("Missing terminal file grant")?,
                )?;
                (
                    false,
                    serde_json::json!({"worktree":worktree,"grantId":id,"absolutePath":absolute}),
                )
            }
            _ => anyhow::bail!("The terminal link did not resolve to a file"),
        };
        let method = match view {
            TerminalFileView::Resolve => unreachable!(),
            TerminalFileView::Text if inside => "files.read",
            TerminalFileView::Text => "files.readTerminalArtifact",
            TerminalFileView::Preview if inside => "files.readPreview",
            TerminalFileView::Preview => "files.readTerminalArtifactPreview",
            TerminalFileView::Stat if inside => "files.stat",
            TerminalFileView::Stat => "files.statTerminalArtifact",
            TerminalFileView::Chunk => {
                params["offset"] = offset.unwrap_or(0).into();
                params["length"] = length.unwrap_or(65536).into();
                if inside {
                    "files.readChunk"
                } else {
                    "files.readTerminalArtifactChunk"
                }
            }
        };
        self.call(method, Some(params)).await
    }
    async fn call(&mut self, method: &str, params: Option<Value>) -> Result<Value> {
        self.call_with_id(method, params, uuid::Uuid::new_v4())
            .await
    }
    async fn call_with_id(
        &mut self,
        method: &str,
        params: Option<Value>,
        id: uuid::Uuid,
    ) -> Result<Value> {
        let socket = &mut self.socket;
        let channel = &mut self.channel;
        let id = id.to_string();
        let streaming = matches!(
            method,
            "git.generateCommitMessage" | "git.generatePullRequestFields"
        ) && params.as_ref().is_some_and(|p| p["stream"] == true);
        let generation = params.as_ref().map(|p| p["generationId"].clone());
        let rpc = rpc_request(&id, method, &self.token, params);
        socket
            .send(Message::text(channel.seal_text(&rpc.to_string())?))
            .await?;
        loop {
            let reply: Value = serde_json::from_str(&channel.open_text(&text(socket).await?)?)?;
            if reply["_keepalive"] == true {
                continue;
            }
            check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
            if streaming && reply["streaming"] == true {
                let event = &reply["result"];
                ensure!(
                    event["delta"].is_string()
                        && Some(&event["generationId"]) == generation.as_ref(),
                    "Invalid draft delta"
                );
                eprintln!(
                    "{}",
                    serde_json::json!({"generationId":event["generationId"],"delta":event["delta"]})
                );
                continue;
            }
            return Ok(reply);
        }
    }
}
