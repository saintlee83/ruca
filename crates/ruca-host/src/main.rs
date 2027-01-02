macro_rules! println {
    ($($line:tt)*) => { ruca_sessions::print_line(format_args!($($line)*)) };
}

mod activity;
mod chat_history_usage;
mod restart_impact;
use crate::git_inspection::auto_name;
mod agent_chat;
mod agent_path;
#[cfg(unix)]
mod agent_teams;
mod agent_updates;
mod agents;
mod artifacts;
mod bot_admin;
mod bot_tools;
mod bots;
mod browser_review;
mod catalog;
mod catalog_edits;
mod chat_store;
mod chat_upload;
mod child_tree;
mod clipboard;
mod devices;
mod executable;
mod files;
mod folders;
mod git_inspection;
mod google;
mod history;
mod hosted_account;
mod hosted_stacks;
mod introductions;
mod jira;
mod linear_context;
mod linear_views;
mod managed;
mod mcp_servers;
mod memory;
mod nested_worktrees;
mod observations;
mod options;
mod orchestration;
mod peer_box;
mod peer_desktops;
mod peer_mail;
mod plugins;
mod ports;
mod preflight;
#[cfg(all(test, unix))]
#[path = "../../ruca-sessions/tests/fixtures/program.rs"]
mod program;
mod project_groups;
mod provider_pages;
mod relay;
mod repo_settings;
mod run_mail;
mod schedules;
mod session_archive;
mod session_handoff;
mod session_search;
mod settings;
mod shares;
mod shells;
mod skills;
mod ssh_targets;
mod terminal_mux;
mod terminal_stream;
mod terminals;
mod usage;
#[cfg(target_os = "linux")]
mod user_service;
mod user_webhooks;
mod workspace_space;
mod worktree_edits;
mod worktree_lineage;
mod worktree_ps;
use devices::{Devices, random_token};

use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use clap::{Parser, Subcommand};
use futures_util::{SinkExt, StreamExt};
use libsodium_rs::utils;
use ruca_transport::paired::{KeyPair, Session, Transport, accept_hello};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::{
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, accept_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

#[derive(Parser)]
#[command(
    name = env!("CARGO_BIN_NAME"),
    version,
    about = "Serve a local ruca project's catalog to directly paired v2 clients"
)]
struct Args {
    #[command(flatten)]
    bots: bots::BotOptions,
    #[command(flatten)]
    bot_admin: bot_admin::Options,
    #[command(flatten)]
    bot_tools: Box<bot_tools::Options>,
    #[command(flatten)]
    plugins: plugins::Options,
    #[command(flatten)]
    google: Box<google::Options>,
    #[command(flatten)]
    managed: Box<managed::Options>,
    #[command(flatten)]
    schedules: schedules::ScheduleOptions,
    #[command(flatten)]
    skills: skills::SkillOptions,
    #[command(flatten)]
    catalog_edits: catalog_edits::CatalogOptions,
    #[command(flatten)]
    agent_chats: agent_chat::ChatOptions,
    #[command(flatten)]
    runs: orchestration::RunOptions,
    #[command(flatten)]
    run_mail: run_mail::Options,
    #[command(flatten)]
    auto_name: auto_name::Options,
    /// Share profile-wide terminal capacity and aggregate counts with runtime clients.
    #[arg(long)]
    share_terminal_limit: bool,
    /// Let runtime clients change the profile limit after reading the current policy.
    #[arg(long)]
    edit_terminal_limit: bool,
    /// Bind an isolated, already-running local tmux leader to this active registered worktree.
    #[arg(long,requires_all=["agent_team_socket","agent_team_tmux","agent_team_leader"])]
    share_agent_team: Option<PathBuf>,
    /// Absolute private Unix socket of the dedicated tmux server.
    #[arg(long, requires = "share_agent_team")]
    agent_team_socket: Option<PathBuf>,
    /// Owner-selected tmux executable.
    #[arg(long, requires = "share_agent_team")]
    agent_team_tmux: Option<PathBuf>,
    /// Existing tmux pane ID that authorizes agentTeams.prepareLaunch, for example %0.
    #[arg(long, requires = "share_agent_team")]
    agent_team_leader: Option<String>,
    /// Permit team-only pane split, selection, passive input, capture and cleanup.
    #[arg(long, requires = "share_agent_team")]
    allow_agent_team_panes: bool,
    /// Also permit the owner's exact Claude executable with the fixed teammate-mode arguments.
    #[arg(long, requires = "allow_agent_team_panes")]
    agent_team_worker: Option<PathBuf>,
    /// Permit release and version checks for one installed provider (AGENT=ABSOLUTE_EXECUTABLE).
    #[arg(long, value_name = "AGENT=PATH")]
    share_agent_cli: Vec<String>,
    /// Also permit the provider's fixed update command on this installation.
    #[arg(long, value_name = "AGENT=PATH")]
    allow_agent_cli_update: Vec<String>,
    #[command(flatten)]
    agent_update_policy: agent_updates::PolicyOptions,
    /// Let runtime clients declare a control connection and read other connected desktop names.
    #[arg(long)]
    share_peer_desktops: bool,
    /// Accept self-reported desktop account and computer labels for the host owner.
    #[arg(long)]
    record_desktop_accounts: bool,
    /// Publish this name for the specified desktop installation ID.
    #[arg(long, num_args=2,value_names=["CLIENT_INSTANCE_ID","LABEL"],action=clap::ArgAction::Append)]
    peer_desktop_label: Vec<String>,
    /// IP address and port to advertise. Choose a specific LAN IP for another device.
    #[arg(long, default_value = "127.0.0.1:0")]
    listen: SocketAddr,
    /// Let runtime clients browse names and directory types under one local directory before registration.
    #[arg(long, value_name = "DIRECTORY")]
    share_browse_root: Option<PathBuf>,
    /// Allow read-only cleanup scan and preview of this registered active or archived checkout.
    #[arg(long)]
    share_cleanup_worktree: Vec<PathBuf>,
    /// Permit logical archival at exactly this HEAD when the saved inactivity rule matches.
    #[arg(long,num_args=2,value_names=["WORKTREE","HEAD"],action=clap::ArgAction::Append,requires="share_cleanup_worktree")]
    allow_cleanup_archive: Vec<String>,
    /// Share only aggregate rollout file counts and disk usage in this one Codex home.
    #[arg(long, value_name = "CODEX_HOME")]
    share_codex_history_usage: Option<PathBuf>,
    /// Share total bytes in this profile's chat database and WAL.
    /// Includes bot, run and imported history. It does not estimate reclaimable space.
    #[arg(long)]
    share_chat_history_usage: bool,
    /// Share only counts of unregistered, protected and unverified personal chats.
    #[arg(long)]
    share_old_chat_inventory: bool,
    /// Share counts of in-progress host activity which a restart can interrupt.
    #[arg(long)]
    share_restart_impact: bool,
    /// Share only catalog metadata and path status for this registered plain folder. May be repeated.
    #[arg(long, value_name = "FOLDER")]
    share_folder: Vec<PathBuf>,
    /// Allow runtime pairings to update saved metadata of this registered plain folder. May be repeated.
    #[arg(long, value_name = "FOLDER")]
    edit_folder: Vec<PathBuf>,
    /// Reconnect this exact missing folder ID to the owner-selected existing local directory.
    #[arg(long, num_args = 2, value_names = ["FOLDER_ID","DESTINATION"], allow_hyphen_values=true, action = clap::ArgAction::Append)]
    allow_relink_folder: Vec<String>,
    /// Permit runtime pairings to forget this exact plain-folder registration. May be repeated.
    #[arg(long, value_name = "PATH")]
    allow_remove_folder: Vec<PathBuf>,
    /// Permit desktop clone-target checks on public direct children of this existing parent.
    #[arg(long, value_name = "EXISTING_PARENT")]
    share_clone_parent: Vec<PathBuf>,
    /// Clone this exact public HTTPS URL or local checkout into an absent child of the existing parent.
    #[arg(long,num_args=3,value_names=["SOURCE","EXISTING_PARENT","NAME"],action=clap::ArgAction::Append)]
    allow_clone_repo: Vec<String>,
    /// Permit a desktop to create this exact Git project or plain folder under an existing parent.
    #[arg(long,num_args=3,value_names=["KIND","EXISTING_PARENT","NAME"],action=clap::ArgAction::Append)]
    allow_create_repo: Vec<String>,
    /// Allow a runtime desktop to register this existing primary checkout or plain folder on this host.
    #[arg(long, num_args=2, value_names=["KIND","ABSOLUTE_PATH"], action=clap::ArgAction::Append)]
    allow_add_repo: Vec<String>,
    /// Permit runtime pairings to register this existing plain directory in this project group.
    #[arg(long, num_args = 2, value_names = ["GROUP_ID","EXISTING_PATH"], allow_hyphen_values=true, action = clap::ArgAction::Append)]
    allow_create_folder: Vec<String>,
    /// Share terminal state and chat provider names in active registered workspaces.
    #[arg(long)]
    share_activity: bool,
    #[command(flatten)]
    linear: linear_views::Options,
    /// Canonical HTTPS Jira site for the explicitly shared issue keys.
    #[arg(long)]
    share_jira_site: Option<String>,
    /// Exact Jira issue key that a runtime client may read. May be repeated.
    #[arg(long, requires = "share_jira_site")]
    share_jira_issue: Vec<String>,
    #[command(flatten)]
    jira_site_reads: jira::SiteReads,
    /// Allow runtime clients to query issue and review links attached to registered worktrees.
    #[arg(long)]
    share_references: bool,
    /// Include observed chat IDs and provider names with shared workspace references.
    #[arg(long, requires = "share_references")]
    share_reference_origins: bool,
    /// Allow runtime clients to connect this saved, pinned SSH environment. May be repeated.
    #[arg(long, value_name = "NAME")]
    connect_ssh_target: Vec<String>,
    /// Permit directory browsing on this connected SSH target within its destination's shared root.
    #[arg(long, value_name = "NAME")]
    allow_browse_ssh_target: Vec<String>,
    /// Allow runtime clients to remove only this exact saved SSH registration. May be repeated.
    #[arg(long, value_name = "NAME")]
    allow_remove_ssh_target: Vec<String>,
    /// Allow a runtime pairing to register this exact ID and SSH address with the owner's existing runtime link.
    #[arg(long,num_args=3,value_names=["ID","ADDRESS","PAIRING_FILE"],action=clap::ArgAction::Append)]
    allow_add_ssh_target: Vec<std::ffi::OsString>,
    /// Allow runtime clients to change this exact SSH registration's display label.
    #[arg(long, value_name = "NAME")]
    allow_label_ssh_target: Vec<String>,
    /// Permit one existing SSH registration to move to this exact address, retaining its runtime credential.
    #[arg(long,num_args=2,value_names=["ID","NEW_ADDRESS"],action=clap::ArgAction::Append)]
    allow_move_ssh_target: Vec<String>,
    /// Share the profile scheduler's pause state with paired runtime clients.
    #[arg(long)]
    share_automatic_work: bool,
    /// Allow paired runtime clients to clear the operator pause on scheduled and event work.
    #[arg(long)]
    allow_resume_automatic_work: bool,
    /// Allow runtime clients to list this host's registered SSH targets and WSL distributions.
    #[arg(long)]
    share_host_targets: bool,
    /// Diagnose required tools and disk space for this registered worktree. May be repeated.
    #[arg(long, value_name = "WORKTREE")]
    diagnose_workspace: Vec<PathBuf>,
    /// Share local agent IDs and Windows shell availability with paired runtime clients.
    #[arg(long)]
    share_host_diagnostics: bool,
    /// Allow checking github.com authentication through this installed gh executable.
    #[arg(long, requires = "share_host_diagnostics", value_name = "GH")]
    check_github_auth: Option<PathBuf>,
    /// Allow checking gitlab.com authentication through this installed glab executable.
    #[arg(long, requires = "share_host_diagnostics", value_name = "GLAB")]
    check_gitlab_auth: Option<PathBuf>,
    /// Allow an explicitly chosen login shell to refresh the shared agent inventory PATH.
    #[arg(long, requires = "share_host_diagnostics", value_name = "SHELL")]
    agent_login_shell: Option<PathBuf>,
    /// Share aggregate agent process lifetimes and confirmed review creation counts.
    #[arg(long)]
    share_activity_stats: bool,
    /// Share physical memory, CPU load and this headless host's resident memory history.
    #[arg(long)]
    share_runtime_memory: bool,
    /// Include terminal CPU and resident bytes from this registered worktree in paired host-memory.
    #[arg(long, value_name = "WORKTREE")]
    share_worktree_memory: Vec<PathBuf>,
    #[command(flatten)]
    projects: options::WorktreeOptions,
    #[command(flatten)]
    reviews: options::ReviewOptions,
    #[command(flatten)]
    gitlab: options::GitlabOptions,
    /// Share the hosting provider inferred from this registered Git project's fetch URLs.
    #[arg(long, value_name = "REPO")]
    share_review_provider: Vec<PathBuf>,
    /// Share the selected GitHub issue source for this registered local project.
    #[arg(long, value_name = "REPO")]
    share_github_issue_source: Vec<PathBuf>,
    /// Share GitHub label and assignable-user suggestions for this registered project.
    #[arg(long, value_name = "PROJECT")]
    share_github_field_options: Vec<PathBuf>,
    /// Cadence for conditional validation of timer-driven PR checks on this host.
    #[arg(
        long,
        default_value = "default",
        value_name = "default|reduced|minimal|off"
    )]
    github_check_refresh: ruca_workspace::github::checks::refresh::Cadence,
    /// Permit desktop credentials to read PR merge queue status for this GitHub project.
    #[arg(long, value_name = "PROJECT")]
    share_github_merge_queue: Vec<PathBuf>,
    /// Share the private and shared issue command text for this registered primary project.
    #[arg(long, value_name = "PROJECT")]
    share_issue_command: Vec<PathBuf>,
    /// Allow the paired runtime to save the private issue command text for this primary project.
    #[arg(long, value_name = "PROJECT")]
    edit_issue_command: Vec<PathBuf>,
    #[command(flatten)]
    sessions: options::SessionOptions,
    /// Permit paired runtime clients to save and remove sparse presets on this Git project.
    #[arg(long, value_name = "PROJECT")]
    edit_sparse_presets: Vec<PathBuf>,
    /// Allow changing the configured Git base for future worktrees in this primary project.
    #[arg(long, value_name = "PROJECT")]
    edit_repo_base: Vec<PathBuf>,
    /// Share locally published artifact snapshots in this active, registered worktree.
    #[arg(long, value_name = "WORKTREE")]
    share_artifacts: Vec<PathBuf>,
    /// Share one active public artifact link and static preview with this paired phone.
    #[arg(long, num_args=3, value_names=["DEVICE_ID","WORKTREE","ARTIFACT_ID"], action=clap::ArgAction::Append, requires="identity_file")]
    share_mobile_artifact: Vec<String>,
    /// Allow a desktop to publish the supplied source key at this owner-selected public origin.
    #[arg(long, num_args=4, value_names=["WORKTREE","SOURCE_KEY","ORIGIN","TTL_SECONDS"], action=clap::ArgAction::Append)]
    manage_artifact: Vec<String>,
    /// Allow runtime clients to format unsaved text with this worktree's owner-selected formatter.
    #[arg(long)]
    format_files: Vec<PathBuf>,
    /// Share files in this active worktree with runtime clients. May be repeated.
    #[arg(long, value_name = "WORKTREE")]
    share_files: Vec<PathBuf>,
    /// Permit explicit read-only traversal of contained links in this file share.
    #[arg(long, value_name = "WORKTREE")]
    share_file_links: Vec<PathBuf>,
    /// Watch visible file metadata under one worktree-relative directory (use . for the root).
    #[arg(long, value_names = ["WORKTREE", "DIRECTORY"], num_args = 2)]
    watch_files: Vec<PathBuf>,
    /// Share the current user's TCP listeners in this exact registered worktree with runtime clients.
    #[arg(long, value_name = "WORKTREE")]
    share_ports: Vec<PathBuf>,
    /// Allow stopping this exact running development listener in the specified registered worktree.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[arg(long,num_args=3,value_names=["WORKTREE","PID","PORT"])]
    stop_worktree_port: Vec<String>,
    /// Permit a page probe to this exact running local service. Repeat with another URL path to allow a redirect or icon.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[arg(long,num_args=3,value_names=["WORKTREE","PID","LOOPBACK_URL"])]
    probe_port_page: Vec<String>,
    /// Pin the SHA-256 DER leaf certificate of an authorized HTTPS listener.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[arg(long,num_args=3,value_names=["PID","PORT","SHA256"])]
    probe_port_cert: Vec<String>,
    /// Permit bounded byte-range reads in this registered worktree. May be repeated.
    #[arg(long, value_name = "WORKTREE")]
    share_binary_files: Vec<PathBuf>,
    #[command(flatten)]
    repository: options::GitOptions,
    /// Permit reading and guarded replacement of existing project text files. May be repeated.
    #[arg(long, value_name = "WORKTREE")]
    edit_files: Vec<PathBuf>,
    /// Permit exclusive file and directory creation in an active worktree. May be repeated.
    #[arg(long, value_name = "WORKTREE")]
    create_files: Vec<PathBuf>,
    /// Allow runtime clients to copy or rename regular files within this active worktree.
    #[arg(long, value_name = "WORKTREE")]
    transfer_files: Vec<PathBuf>,
    /// Approve one immutable directory tree for publication under this unused relative path.
    #[arg(long, num_args=3, value_names=["WORKTREE","FROM","TO"], action=clap::ArgAction::Append)]
    allow_copy_directory: Vec<String>,
    /// Approve moving one captured directory to this unused worktree-relative path.
    #[arg(long, num_args=3, value_names=["WORKTREE","FROM","TO"], action=clap::ArgAction::Append)]
    allow_rename_directory: Vec<String>,
    /// Allow permanent recursive deletion of this one captured worktree directory.
    #[arg(long,num_args=2,value_names=["WORKTREE","RELATIVE_DIRECTORY"],action=clap::ArgAction::Append)]
    allow_delete_directory: Vec<String>,
    /// Allow permanent deletion of this one currently registered regular file, preserving an identity and bytes check.
    #[arg(long, num_args = 2, value_names = ["WORKTREE","RELATIVE_FILE"], action = clap::ArgAction::Append)]
    allow_delete_file: Vec<String>,
    /// Permit a paired runtime to upload new binary files into this registered worktree.
    #[arg(long, value_name = "WORKTREE")]
    upload_files: Vec<PathBuf>,
    /// Allow create-only chunked imports and verified resumption in this active worktree.
    #[arg(long, value_name = "WORKTREE")]
    resumable_upload_files: Vec<PathBuf>,
    /// Permit replacing regular binary files in this worktree only with their verified original SHA-256.
    #[arg(long, value_name = "WORKTREE")]
    replace_upload_files: Vec<PathBuf>,
    /// Share read-only terminal output for this active worktree. May be repeated.
    #[arg(long, value_name = "WORKTREE")]
    share_terminals: Vec<PathBuf>,
    /// Allow a live shared PTY to open one exact local file from a terminal link.
    #[arg(long, num_args = 3, value_names = ["WORKTREE", "PTY", "FILE"])]
    share_terminal_file: Vec<PathBuf>,
    /// Share only this registered worktree’s PTY counts and structured agent state.
    #[arg(long, value_name = "WORKTREE")]
    share_worktree_ps: Vec<PathBuf>,
    /// Let runtime clients propose a new Ruca browser tab in this workspace for local review.
    #[arg(long, value_name = "WORKTREE")]
    allow_browser_review: Vec<PathBuf>,
    /// Share read-only disk usage analysis of this registered worktree.
    #[arg(long, value_name = "WORKTREE")]
    share_workspace_space: Vec<PathBuf>,
    /// Allow existence checks on absolute paths under this registered worktree.
    #[arg(long, value_name = "WORKTREE")]
    share_host_paths: Vec<PathBuf>,
    #[command(flatten)]
    mcp_servers: mcp_servers::Options,
    /// Share Git status for exactly one attached folder workspace member.
    #[arg(long,num_args=2,value_names=["FOLDER","MEMBER"],action=clap::ArgAction::Append)]
    share_task_folder_status: Vec<PathBuf>,
    /// Share changed-file previews for exactly one attached Git member.
    #[arg(long,num_args=2,value_names=["FOLDER","MEMBER"],action=clap::ArgAction::Append)]
    share_task_folder_diff: Vec<PathBuf>,
    #[command(flatten)]
    activity_marks: worktree_ps::marks::Options,
    /// Allow paired runtime clients to resolve the selected local Linear issue for this worktree.
    #[arg(long, value_name = "WORKTREE")]
    share_linear_context: Vec<PathBuf>,
    /// Allow runtime credentials to read and control existing interactive PTYs in this worktree.
    #[arg(long, value_name = "WORKTREE")]
    control_terminals: Vec<PathBuf>,
    /// Permit exact stops of existing interactive PTYs in this registered worktree.
    #[arg(long, value_name = "WORKTREE")]
    stop_terminals: Vec<PathBuf>,
    /// Share recovery status for one terminal, without its command or output.
    #[arg(long,num_args=2,value_names=["WORKTREE","TERMINAL_UUID"],action=clap::ArgAction::Append)]
    inspect_terminal_recovery: Vec<String>,
    /// Reattach read-only to one previously shared terminal. Never restart its command.
    #[arg(long,num_args=2,value_names=["WORKTREE","TERMINAL_UUID"],action=clap::ArgAction::Append)]
    allow_terminal_recovery: Vec<String>,
    /// Permit runtime clients to start the fixed program in this one registered worktree.
    #[arg(long, value_name = "WORKTREE", requires = "terminal_program")]
    start_terminal: Option<PathBuf>,
    /// Only retry this finished approved Codex/Claude resume PTY. Replaces ordinary creation for the grant.
    #[arg(long, value_name="SOURCE_UUID", requires_all=["start_terminal","identity_file"])]
    restore_terminal_source: Option<uuid::Uuid>,
    /// Absolute path to the operator-approved executable.
    #[arg(long, value_name = "EXECUTABLE", requires = "start_terminal")]
    terminal_program: Option<PathBuf>,
    /// One fixed argument for that program. Repeat and use = for values beginning with a dash.
    #[arg(long, value_name = "VALUE", requires = "terminal_program")]
    terminal_arg: Vec<std::ffi::OsString>,
    /// New access-link file in a private directory. Restarting the host invalidates the link.
    #[arg(long)]
    pairing_file: Option<PathBuf>,
    /// New direct mobile pairing link, with a single-use ticket.
    #[arg(long)]
    mobile_pairing_file: Option<PathBuf>,
    /// Private SQLite file for a stable host key and mobile devices across restarts.
    #[arg(long, global = true)]
    identity_file: Option<PathBuf>,
    /// Run the enrolled loopback host for the lifetime of its SSH control channel.
    #[arg(long, hide = true, requires = "identity_file", conflicts_with_all = ["pairing_file", "mobile_pairing_file", "relay_director"])]
    ssh_foreground_owner_key: Option<String>,
    /// Public HTTPS origin of the ruca relay director.
    #[arg(long, requires = "relay_token_file")]
    relay_director: Option<String>,
    /// File containing the short-lived host-control JWT issued for this host identity.
    #[arg(long, requires = "relay_director")]
    relay_token_file: Option<PathBuf>,
    /// Preferred region for an initial relay assignment.
    #[arg(long, requires = "relay_director", value_parser = ["us-central1", "asia-east2"])]
    relay_region: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Manage the local Linux systemd user service for a fixed loopback runtime.
    #[cfg(target_os = "linux")]
    Service {
        #[command(subcommand)]
        command: user_service::Action,
    },
    /// Sample live terminal and structured agent usage in the selected registered worktrees.
    Memory {
        #[arg(long = "worktree", required = true, value_name = "WORKTREE")]
        worktrees: Vec<PathBuf>,
    },
    /// Inspect checkout cleanup evidence and review rules on this machine.
    Cleanup {
        #[command(subcommand)]
        command: git_inspection::cleanup::Owner,
    },
    /// Inspect or retry the selected legacy restore with the current owner's exact terminal grant.
    LegacyTerminalRestore {
        #[arg(long)]
        status: bool,
    },
    /// Initialize or inspect the stable public host identity used by the relay issuer.
    RelayIdentity,
    /// Send an authenticated introduction or manage this host's approval inbox.
    Introductions {
        #[command(subcommand)]
        command: introductions::Command,
    },
    /// Send user-authored mail between paired hosts and acknowledge local inbox entries.
    Mail {
        #[command(subcommand)]
        command: peer_mail::Command,
    },
    /// Manage a specific owner-approved worker on a reciprocally paired host.
    Federation {
        #[arg(long)]
        environment: String,
        #[command(subcommand)]
        command: ruca_remote::federation::Command,
    },
    /// Sign in to an operator-selected organizational OIDC issuer.
    Auth {
        #[command(subcommand)]
        command: hosted_account::Command,
    },
    /// List the account and computer labels that desktops have declared to this host.
    DesktopAccountClaims,
    /// List mobile device IDs in the identity file.
    Devices,
    /// Invalidate this mobile device, including requests on open connections.
    Revoke { device_id: String },
}

fn scheduler_state(host: &Host, resume: bool) -> Result<serde_json::Value, shares::Fault> {
    let unavailable = (
        "scheduler_unavailable",
        "Could not access this host's scheduler state",
    );
    let chats = ruca_sessions::Store::at(host.store.profile_dir())
        .and_then(|s| s.chats())
        .map_err(|_| unavailable)?;
    let paused = |p: ruca_sessions::chat::schedule::Pause| json!({"kind":"paused","reason":p.reason,"since":p.since});
    let normal = json!({"kind":"normal"});
    let mut status = json!({"admission":"enforce","rucaScope":"schedules-and-events"});
    if let Some(grant) = &host.terminal_start
        && grant.restore.is_some()
    {
        match grant.records(&host.store, &host.id) {
            Ok(records) => status["legacyRestores"] = records,
            Err(shares::DENIED) => status["legacyRestores"] = json!([]),
            Err(e) => return Err(e),
        }
    }
    let (state, critical) = chats.scheduler_snapshot(resume).map_err(|_| unavailable)?;
    if critical {
        status["rucaPressureCritical"] = json!(true);
    }
    if resume {
        status["mode"] = normal;
        status["cleared"] = state.map_or(serde_json::Value::Null, paused);
    } else {
        status["mode"] = state.map_or(normal, paused);
    }
    Ok(json!({"automaticWork":status}))
}

struct Host {
    restart_impact: restart_impact::Activity,
    task_folders: git_inspection::task_folder::Grants,
    peer_desktops: Option<peer_desktops::Registry>,
    record_desktop_accounts: bool,
    browse_root: Option<files::browse::Grant>,
    history: Option<Arc<history::Service>>,
    chat_history_usage: chat_history_usage::Grant,
    old_chats: chat_history_usage::OldChats,
    jira: Option<jira::Grant>,
    linear_views: linear_views::Grants,
    linear_context: linear_context::Grants,
    folders: folders::Grants,
    ssh_targets: ssh_targets::Targets,
    ssh_additions: ssh_targets::add::Additions,
    ssh_moves: ssh_targets::move_address::Moves,
    project_groups: project_groups::Groups,
    clone_parents: files::nested_projects::Grants,
    repo_clone: files::nested_projects::creation::Clones,
    repo_create: files::nested_projects::creation::Creations,
    repo_add: files::nested_projects::registration::Destinations,
    nested_projects: files::nested_projects::Grants,
    repo_settings: repo_settings::Grants,
    repo_hooks: repo_settings::Grants,
    hook_sources: repo_settings::Grants,
    repo_refs: repo_settings::Grants,
    github_check_details: repo_settings::github::CheckGrants,
    github_accounts: repo_settings::github_accounts::Accounts,
    github_login: repo_settings::github_login::Projects,
    gitlab_quota: Option<ruca_workspace::gitlab::quota::Grant>,
    gitlab_items: repo_settings::gitlab_items::Projects,
    gitlab_item_details: repo_settings::gitlab_items::Projects,
    gitlab_discussions: repo_settings::gitlab_items::Projects,
    gitlab_merges: repo_settings::gitlab_items::Projects,
    gitlab_mr_updates: repo_settings::gitlab_items::Projects,
    gitlab_issue_creation: repo_settings::gitlab_items::Projects,
    gitlab_issue_updates: repo_settings::gitlab_items::Projects,
    gitlab_mr_state: repo_settings::gitlab_items::Projects,
    gitlab_reviewers: repo_settings::gitlab_items::Projects,
    gitlab_issue_list: repo_settings::gitlab_items::Projects,
    gitlab_mr_list: repo_settings::gitlab_items::Projects,
    gitlab_work_item_list: repo_settings::gitlab_items::Projects,
    gitlab_issue_notes: repo_settings::gitlab_items::Projects,
    gitlab_mr_notes: repo_settings::gitlab_items::Projects,
    gitlab_inline_notes: repo_settings::gitlab_items::Projects,
    gitlab_todos: repo_settings::gitlab_items::Projects,
    gitlab_traces: repo_settings::gitlab_items::Projects,
    gitlab_retries: repo_settings::gitlab_items::Retries,
    gitlab_labels: repo_settings::gitlab_items::Projects,
    gitlab_assignable_users: repo_settings::gitlab_items::Projects,
    github_writes: repo_settings::github::Writes,
    github_items: repo_settings::github::CheckGrants,
    github_pr_files: repo_settings::github::CheckGrants,
    github_quota: repo_settings::github::CheckGrants,
    github_checks: repo_settings::github::CheckGrants,
    github_issue_types: repo_settings::github::CheckGrants,
    github_type_edits: repo_settings::github::CheckGrants,
    github_project_views: repo_settings::github_views::Projects,
    github_project_tables: repo_settings::github_views::Projects,
    github_project_field_edits: repo_settings::github_views::Projects,
    github_project_discovery: repo_settings::github_discovery::Accounts,
    forge: repo_settings::forge::Access,
    github_field_options: repo_settings::github::CheckGrants,
    github_merge_queue: repo_settings::github::CheckGrants,
    hosted_stacks: hosted_stacks::Grants,
    hosted_reviews: hosted_stacks::Grants,
    hosted_eligibility: hosted_stacks::Grants,
    hosted_branches: hosted_stacks::Grants,
    hosted_branch_ttl: u64,
    issue_commands: repo_settings::Grants,
    issue_edits: repo_settings::Grants,
    require_server_introductions: Vec<uuid::Uuid>,
    share_server_allowances: Vec<uuid::Uuid>,
    server_allowance_edits: Vec<introductions::allowances::Edit>,
    share_session_search: bool,
    manage_session_search: bool,
    share_session_titles: Vec<uuid::Uuid>,
    prepare_session_handoff: Vec<uuid::Uuid>,
    session_archive: Option<session_archive::Access>,
    share_session_history: Vec<uuid::Uuid>,
    share_server_asks: Vec<uuid::Uuid>,
    decide_server_asks: Vec<uuid::Uuid>,
    receive_chat_attachments: Vec<uuid::Uuid>,
    share_chat_attachments: Vec<uuid::Uuid>,
    runs: Option<orchestration::Grants>,
    run_mail: Option<run_mail::Grants>,
    agent_chats: Option<agent_chat::Grants>,
    skills: skills::Grants,
    schedules: Option<schedules::Grants>,
    bots: Option<bots::Grants>,
    bot_admin: Option<bot_admin::Grants>,
    plugins: plugins::Grants,
    google: Option<google::Grants>,
    bot_tools: Option<bot_tools::Grants>,
    managed: Option<managed::Grant>,
    webhooks: Option<user_webhooks::Grants>,
    sparse_edits: repo_settings::Grants,
    base_edits: repo_settings::Grants,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    page_probes: ports::page::Pages,
    port_scans: ports::Grants,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    port_stops: ports::Stops,
    preflight: preflight::Checks,
    diagnostics: shares::Shares,
    removal_previews: nested_worktrees::Previews,
    detected_worktrees: repo_settings::Grants,
    retired_worktrees: repo_settings::Grants,
    worktree_lineage: worktree_lineage::Grants,
    catalog_edits: catalog_edits::Grants,
    worktree_order: worktree_edits::Grants,
    worktree_annotations: worktree_edits::Grants,
    caller_parents: worktree_lineage::Grants,
    create_worktree: Option<git_inspection::new_worktree::Grant>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    remove_worktree: Option<git_inspection::retire_worktree::Grant>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    archive_worktree: Option<git_inspection::archive_worktree::Grant>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    restore_worktree: Option<git_inspection::archive_worktree::Grant>,
    memory: Option<Mutex<memory::Memory>>,
    worktree_memory: Option<memory::Worktrees>,
    share_host_targets: bool,
    share_activity_stats: bool,
    share_host_diagnostics: bool,
    agent_path: agent_path::Inventory,
    agent_updates: Option<Arc<agent_updates::Service>>,
    #[cfg(unix)]
    agent_teams: Option<agent_teams::Team>,
    key: KeyPair,
    token: String,
    id: String,
    store: Store,
    cleanup: git_inspection::cleanup::Grants,
    share_activity: bool,
    share_automatic_work: bool,
    allow_resume_automatic_work: bool,
    share_references: bool,
    share_reference_origins: bool,
    files: shares::Shares,
    artifacts: artifacts::Grants,
    phone_artifacts: artifacts::mobile::Grants,
    artifact_publishers: artifacts::publish::Grants,
    binary_files: shares::Shares,
    binary_protected: Vec<same_file::Handle>,
    search_grants: files::SearchGrants,
    file_links: files::LinkReads,
    watches: files::watch::Grants,
    formatters: files::format::Grants,
    directory_pages: Arc<files::pages::Cache>,
    fetches: git_inspection::fetch::Grants,
    drafts: git_inspection::drafts::Grants,
    jira_summary: Option<Arc<jira::summary::Grant>>,
    git: git_inspection::Grants,
    git_links: git_inspection::Grants,
    git_index: git_inspection::Grants,
    conflicts: git_inspection::conflict::Grants,
    discard: git_inspection::discard::Grants,
    commits: git_inspection::commit::Grants,
    branch_creates: git_inspection::BranchWrites,
    branch_switches: git_inspection::BranchWrites,
    branch_advances: git_inspection::BranchAdvances,
    commit_action: Option<git_inspection::CommitAction>,
    git_sequence: git_inspection::sequence::Grants,
    local_base_sync: git_inspection::local_base_sync::Grants,
    git_index_protected: Vec<same_file::Handle>,
    edits: shares::Shares,
    edit_permissions: files::EditPermissions,
    creates: shares::Shares,
    uploads: shares::Shares,
    upload_registrations: files::upload::Registrations,
    upload_protected: Vec<same_file::Handle>,
    clipboard: Option<clipboard::Images>,
    upload_slots: Arc<Semaphore>,
    resumable_uploads: files::resume::Service,
    directory_copies: files::copy_directory::Grants,
    directory_moves: files::copy_directory::Grants,
    directory_deletions: files::delete_directory::Grants,
    exact_deletions: files::delete::Grants,
    transfers: shares::Shares,
    transfer_protected: Vec<same_file::Handle>,
    create_protected: Vec<same_file::Handle>,
    terminals: shares::Shares,
    active_terminals: terminals::active::Grants,
    terminal_files: files::terminal_links::Grants,
    worktree_ps: worktree_ps::Grants,
    browser_review: browser_review::Grants,
    workspace_space: workspace_space::Grants,
    auto_name: auto_name::Grants,
    host_paths: files::host_paths::Grants,
    mcp_servers: mcp_servers::Grants,
    activity_marks: Option<worktree_ps::marks::Grants>,
    usage: Option<usage::Grants>,
    agent_settings: settings::AgentAccess,
    quick: Option<settings::quick::Grants>,
    terminal_limit: Option<terminals::policy::Grant>,
    terminal_controls: shares::Shares,
    terminal_stops: shares::Shares,
    terminal_stop_set: Option<terminals::stop_set::Grant>,
    workspace_sleep: Option<terminals::sleep::Grant>,
    terminal_recovery: terminals::recovery::Grants,
    terminal_panes: terminals::recovery::Panes,
    terminal_start: Option<terminals::launch::Grant>,
    persistent_identity: bool,
    devices: Mutex<Devices>,
}

fn encode_offer(
    addr: SocketAddr,
    public_key: &[u8],
    runtime_token: &str,
    mobile: Option<(&str, &str)>,
    relay: Option<Value>,
) -> String {
    let (scope, token) = mobile
        .map(|(_, token)| ("mobile", token))
        .unwrap_or(("runtime", runtime_token));
    let mut offer = json!({"v":2,"scope":scope,"endpoint":format!("ws://{addr}"),
            "publicKeyB64":STANDARD.encode(public_key),"deviceToken":token});
    if let Some((id, _)) = mobile {
        offer["pairedDeviceId"] = json!(id);
    }
    if let Some(relay) = relay {
        offer["relay"] = relay;
    }
    format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    )
}

impl Host {
    fn encoded_offer(
        &self,
        addr: SocketAddr,
        mobile: Option<(&str, &str)>,
        relay: Option<Value>,
    ) -> String {
        encode_offer(
            addr,
            self.key.public_key.as_bytes(),
            &self.token,
            mobile,
            relay,
        )
    }

    fn write_offer(
        &self,
        addr: SocketAddr,
        path: &Path,
        mobile: Option<(&str, &str)>,
        relay: Option<Value>,
    ) -> Result<()> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = NamedTempFile::new_in(parent)?;
        writeln!(tmp, "{}", self.encoded_offer(addr, mobile, relay))?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path)
            .context("Choose a new path for the access link")?;
        Ok(())
    }
}

type Socket = ruca_relay_client::Socket;

impl Host {
    // Use the same grants for the initial WebSocket limit and the authenticated method check.
    fn scoped_edit_frame(&self, method: Option<&str>) -> bool {
        if self.plugins.large(method) || self.google.as_ref().is_some_and(|g| g.large(method)) {
            return true;
        }
        if self.linear_views.changes_enabled()
            && matches!(
                method,
                None | Some(
                    "linear.createIssue"
                        | "linear.issueCreate"
                        | "linear.createProject"
                        | "linear.updateIssue"
                        | "linear.saveIssue"
                )
            )
        {
            return true;
        }
        if self.jira_summary.is_some() && method.is_none_or(|m| m == "jira.generateIssueSummary") {
            return true;
        }
        if self.quick.as_ref().is_some_and(|g| g.writable())
            && method.is_none_or(|m| m == "settings.updateTerminalQuickCommands")
        {
            return true;
        }
        if self.terminal_files.writable()
            && method.is_none_or(|m| m == "files.writeTerminalArtifact")
        {
            return true;
        }
        if self.github_writes.enabled()
            && matches!(
                method,
                None | Some(
                    "github.createIssue"
                        | "github.updateIssue"
                        | "github.project.updateIssueBySlug"
                        | "github.project.updatePullRequestBySlug"
                        | "github.project.addIssueCommentBySlug"
                        | "github.project.updateIssueCommentBySlug"
                        | "ruca.github.editComment"
                        | "github.addIssueComment"
                        | "github.updatePR"
                        | "github.addPRReviewComment"
                        | "github.addPRReviewCommentReply"
                )
            )
        {
            return true;
        }
        if self
            .agent_chats
            .as_ref()
            .is_some_and(|g| g.large_request(method))
            || self.bots.as_ref().is_some_and(|g| g.large_request(method))
        {
            return true;
        }
        [
            ("clipboard.saveImageAsTempFile", self.clipboard.is_some()),
            ("clipboard.appendImageUploadChunk", self.clipboard.is_some()),
            ("skills.uploadChunk", self.skills.can_upload()),
            ("worktree.set", self.worktree_annotations.enabled()),
            ("worktree.persistSortOrder", self.worktree_order.enabled()),
            (
                "linear.addIssueComment",
                self.linear_views.can_post_comments(),
            ),
            (
                "linear.issueAddComment",
                self.linear_views.can_post_comments(),
            ),
            ("linear.commentEdit", self.linear_views.can_edit_comments()),
            (
                "jira.updateIssue",
                self.jira
                    .as_ref()
                    .is_some_and(|g| g.can_comment_on_transition()),
            ),
            (
                "jira.createIssue",
                self.jira.as_ref().is_some_and(|g| g.can_create()),
            ),
            (
                "jira.addIssueComment",
                self.jira.as_ref().is_some_and(|grant| grant.can_comment()),
            ),
            ("gitlab.updateMR", self.gitlab_mr_updates.enabled()),
            ("gitlab.createIssue", self.gitlab_issue_creation.enabled()),
            ("gitlab.updateIssue", self.gitlab_issue_updates.enabled()),
            ("gitlab.addIssueComment", self.gitlab_issue_notes.enabled()),
            ("gitlab.addMRComment", self.gitlab_mr_notes.enabled()),
            (
                "gitlab.addMRInlineComment",
                self.gitlab_inline_notes.enabled(),
            ),
        ]
        .into_iter()
        .any(|(name, granted)| granted && method.is_none_or(|requested| requested == name))
    }
    fn accepts_large_requests(&self) -> bool {
        self.github_writes.can_upload()
            || self.bots.as_ref().is_some_and(|g| g.accepts_avatar())
            || self.formatters.enabled()
            || self.artifact_publishers.enabled()
            || self.cleanup.enabled()
            || !self.prepare_session_handoff.is_empty()
            || !self.share_session_history.is_empty()
            || !self.share_session_titles.is_empty()
    }
}

const SMALL_FRAME: usize = 64 * 1024;
const UPLOAD_SLOTS: usize = 8;
// The encrypted, padded base64 representation of a bounded 4 MiB paired JSON document.
const LARGE_RPC_FRAME: usize = 6 * 1024 * 1024;
const EDIT_FRAME: usize = 2 * 1024 * 1024;

async fn receive(ws: &mut Socket, limit: usize) -> Result<String> {
    match receive_frame(ws, limit, SMALL_FRAME).await? {
        Message::Text(text) => Ok(text.to_string()),
        _ => bail!("Expected text during authentication"),
    }
}
async fn receive_frame(ws: &mut Socket, limit: usize, binary_limit: usize) -> Result<Message> {
    loop {
        match ws.next().await.context("Disconnected")?? {
            Message::Text(text) => {
                ensure!(text.len() <= limit, "Runtime request is too large");
                return Ok(Message::Text(text));
            }
            Message::Binary(frame) if frame.len() <= binary_limit => {
                return Ok(Message::Binary(frame));
            }
            Message::Ping(_) => ws.flush().await?,
            Message::Pong(_) => (),
            _ => bail!("Expected text"),
        }
    }
}

async fn send(ws: &mut Socket, channel: &mut Session, value: Value) -> Result<()> {
    ws.send(Message::text(channel.seal_text(&value.to_string())?))
        .await?;
    Ok(())
}

async fn send_scan_frame(
    ws: &mut Socket,
    channel: &mut Session,
    runtime: &str,
    (id, answer, streaming): (String, Result<Value, shares::Fault>, bool),
) -> Result<()> {
    match answer {
        Ok(event) if streaming => terminal_stream::emit(ws, channel, runtime, &id, event).await?,
        other => {
            timeout(
                Duration::from_secs(15),
                send(ws, channel, rpc_reply(runtime, &id, other)),
            )
            .await??
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ClientCapabilities {
    ref_selectors: repo_settings::SelectorForm,
    revert_conflict: bool,
}
impl ClientCapabilities {
    fn read(auth: &Value) -> Self {
        let caps = &auth["clientCapabilities"];
        Self {
            ref_selectors: repo_settings::SelectorForm::from_capabilities(caps),
            revert_conflict: caps.as_array().is_some_and(|xs| {
                xs.iter()
                    .any(|v| v == ruca_transport::catalog::GIT_REVERT_CONFLICT)
            }),
        }
    }
    fn git_result(self, method: &str, mut reply: Value) -> Value {
        if !self.revert_conflict {
            match method {
                "git.conflictOperation" if reply == "revert" => return json!("unknown"),
                "git.status" | "git.submoduleStatus" if reply["conflictOperation"] == "revert" => {
                    reply["conflictOperation"] = "unknown".into()
                }
                _ => (),
            }
        }
        reply
    }
}
async fn authenticate(
    mut ws: Socket,
    host: &Host,
    basis: Option<&relay::Basis>,
) -> Result<(Socket, Session, String, Option<String>, ClientCapabilities)> {
    let transport = match basis {
        Some(b) => Transport::Relay(
            b.control.endpoint["relayHostId"]
                .as_str()
                .context("Missing host ID")?,
        ),
        None => Transport::Direct,
    };
    let hello: Value = serde_json::from_str(&receive(&mut ws, SMALL_FRAME).await?)?;
    let (ready, mut channel) = accept_hello(&hello, &host.key, transport)?;
    ws.send(Message::text(ready.to_string())).await?;
    let auth: Value =
        serde_json::from_str(&channel.open_text(&receive(&mut ws, SMALL_FRAME).await?)?)?;
    let hash = channel.transcript_hash_base64();
    ensure!(
        auth["type"] == "e2ee_auth" && auth["v"] == 2 && auth["transcriptHashB64"] == hash,
        "Authentication failed"
    );
    let token = auth["deviceToken"]
        .as_str()
        .filter(|s| (1..=256).contains(&s.len()))
        .context("Missing credential")?
        .to_owned();
    let device = if utils::memcmp(token.as_bytes(), host.token.as_bytes()) {
        None
    } else {
        Some(
            host.devices
                .lock()
                .unwrap()
                .authenticate(&token)?
                .context("Unknown credential")?,
        )
    };
    if let Some(b) = basis {
        ensure!(
            device.as_deref() == Some(b.device.as_str()),
            "Relay outer credential belongs to another device"
        )
    }
    send(
        &mut ws,
        &mut channel,
        json!({"type":"e2ee_authenticated","v":2,"transcriptHashB64":hash}),
    )
    .await?;
    Ok((ws, channel, token, device, ClientCapabilities::read(&auth)))
}

async fn serve(stream: TcpStream, host: Arc<Host>) -> Result<()> {
    // A 128 KiB UTF-8 edit can expand sixfold in JSON and again under base64 encryption.
    let limit = if host.accepts_large_requests() {
        LARGE_RPC_FRAME
    } else if host.edits.is_empty()
        && host.uploads.is_empty()
        && !host.resumable_uploads.enabled()
        && !host.issue_edits.is_enabled()
        && host.receive_chat_attachments.is_empty()
        && !host.folders.can_edit()
        && !host.scoped_edit_frame(None)
    {
        SMALL_FRAME
    } else {
        EDIT_FRAME
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(limit))
        .max_frame_size(Some(limit));
    let ws = timeout(
        Duration::from_secs(5),
        accept_async_with_config(MaybeTlsStream::Plain(stream), Some(config)),
    )
    .await??;
    serve_socket(ws, host, None).await
}
async fn serve_socket(ws: Socket, host: Arc<Host>, basis: Option<relay::Basis>) -> Result<()> {
    let (mut ws, mut channel, token, device, capabilities) = timeout(
        Duration::from_secs(10),
        authenticate(ws, &host, basis.as_ref()),
    )
    .await??;
    let _connection = host.restart_impact.connected();
    let ordinary_limit = if device.is_none()
        && (!host.edits.is_empty()
            || !host.terminal_controls.is_empty()
            || host.issue_edits.is_enabled()
            || !host.receive_chat_attachments.is_empty()
            || !host.uploads.is_empty()
            || host.resumable_uploads.enabled()
            || host.folders.can_edit())
    {
        EDIT_FRAME
    } else {
        SMALL_FRAME
    };
    let limit = if device.is_none() && host.accepts_large_requests() {
        LARGE_RPC_FRAME
    } else if device.is_none() && host.scoped_edit_frame(None) {
        ordinary_limit.max(EDIT_FRAME)
    } else {
        ordinary_limit
    };
    let mut upload = files::upload::Session::default();
    let resume = files::resume::Connection::new(&host.resumable_uploads);
    let mut image_upload = clipboard::Session::default();
    let mut skill_upload = skills::Session::default();
    let mut chat_upload = chat_upload::Session::default();
    let mut terminal_file_links = files::terminal_links::Connection::default();
    let directory = host.directory_pages.connection();
    let mut presence = host.peer_desktops.as_ref().map(|r| r.session());
    let mut account_installation = None;
    let mut update_events: Option<(String, tokio::sync::broadcast::Receiver<&'static str>)> = None;
    let mut cleanup_session = git_inspection::cleanup::Connection::new(&host.cleanup);
    let mut observation = observations::Connection::default();
    let mut browser = browser_review::Connection::default();
    let mut cloning = files::nested_projects::creation::CloneConnection::default();
    let mut draft = git_inspection::drafts::Connection::default();
    let mut history_reads = history::Connection::default();
    let mut space = workspace_space::Connection::default();
    let mut agent_waits = agents::Waits::default();
    let file_reads = Arc::new(files::Reads::default());
    let mut streams = terminal_stream::Streams::default();
    let mut mux = terminal_mux::Mux::default();
    let mut fits = terminals::fit::Connection::default();
    let mut jira = jira::Stream::default();
    let mut watch: Option<files::watch::Watch> = None;
    let mut heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(20),
        Duration::from_secs(20),
    );
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut tick = tokio::time::interval(Duration::from_millis(120));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        file_reads.expire();
        upload.expire();
        chat_upload.poll(&mut ws, &mut channel, &host.id).await?;
        skill_upload.expire();
        image_upload.expire();
        let (binary_limit, socket_idle) = if chat_upload.streaming() {
            (ruca_transport::catalog::CHAT_STREAM_BYTES + 256, 65)
        } else {
            (SMALL_FRAME, 60)
        };
        let frame = tokio::select! {
            frame = timeout(Duration::from_secs(socket_idle), receive_frame(&mut ws, limit,binary_limit)) => frame??,
            _ = tokio::time::sleep_until(chat_upload.deadline()), if chat_upload.streaming() => continue,
            _ = tick.tick(), if streams.active() || mux.active() => {
                if mux.active(){mux.poll(&mut ws,&mut channel,&host).await?;}
                streams.poll(&mut ws, &mut channel, &host).await?;
                continue;
            }
            _ = heartbeat.tick(), if observation.active() || browser.active() || cloning.active() || mux.enabled() || watch.is_some() || history_reads.active() || draft.active() || update_events.is_some() || agent_waits.active() || space.active() || cleanup_session.active() => {
                timeout(Duration::from_secs(10),send(&mut ws,&mut channel,json!({"_keepalive":true}))).await??;
                continue;
            }
            event = async { watch.as_mut().unwrap().next().await }, if watch.is_some() => {
                terminal_stream::emit(&mut ws,&mut channel,&host.id,&watch.as_ref().unwrap().request,event.clone()).await?;
                if event["type"] == "end" {watch=None;}
                continue;
            }
            result = async {update_events.as_mut().unwrap().1.recv().await}, if update_events.is_some()=>{
                let agent=result.context("Agent update subscriber fell behind")?;
                terminal_stream::emit(&mut ws,&mut channel,&host.id,&update_events.as_ref().unwrap().0,json!({"agent":agent})).await?;
                continue;
            }
            replies=cloning.next(), if cloning.active()=>{
                for (id, result) in replies {
                    timeout(Duration::from_secs(10),send(&mut ws,&mut channel,rpc_reply(&host.id,&id,result))).await??;
                }
                continue;
            }
            (id,event)=browser.next(), if browser.active()=>{
                match event {
                    Ok(data) if browser.active() => terminal_stream::emit(&mut ws,&mut channel,&host.id,&id,data).await?,
                    result => timeout(Duration::from_secs(10),send(&mut ws,&mut channel,rpc_reply(&host.id,&id,result))).await??,
                }
                continue;
            }
            (id,event)=observation.next(), if observation.active()=>{
                match observation.deliver(&host,event).await {
                    Ok(None) => continue,
                    Ok(Some(data))=>terminal_stream::emit(&mut ws,&mut channel,&host.id,&id,data).await?,
                    Err(fault)=>timeout(Duration::from_secs(10),send(&mut ws,&mut channel,rpc_reply(&host.id,&id,Err(fault)))).await??,
                }
                continue;
            }
            (id,event)=draft.next(), if draft.active()=>{
                use git_inspection::drafts::Event;
                match event {
                    Event::Delta(value)=>terminal_stream::emit(&mut ws,&mut channel,&host.id,&id,value).await?,
                    Event::Finished(answer)=>timeout(Duration::from_secs(10),send(&mut ws,&mut channel,rpc_reply(&host.id,&id,answer))).await??,
                }
                continue;
            }
            (id,reply) = agent_waits.next(), if agent_waits.active() => {
                timeout(Duration::from_secs(10),send(&mut ws,&mut channel,rpc_reply(&host.id,&id,reply))).await??;
                continue;
            }
            event = space.next(), if space.active() => {
                send_scan_frame(&mut ws,&mut channel,&host.id,event).await?;
                continue;
            }
            event = cleanup_session.next(), if cleanup_session.active() => {
                send_scan_frame(&mut ws,&mut channel,&host.id,event).await?;
                continue;
            }
            (id,usage) = history_reads.next(), if history_reads.active() => {
                let answer = match usage {
                    Ok(value) => host.history.as_ref().unwrap().current().await.map(|_|json!(value)),
                    Err(fault) => Err(fault),
                };
                let reply = rpc_reply(&host.id,&id,answer);
                timeout(Duration::from_secs(15),send(&mut ws,&mut channel,reply)).await??;
                continue;
            }
            (id,event) = jira.next(), if jira.active() => {
                let reply = match event {
                    Ok(value) => json!({"id":id,"ok":true,"_meta":{"runtimeId":host.id},"streaming":true,"result":value}),
                    Err((code,message)) => json!({"id":id,"ok":false,"_meta":{"runtimeId":host.id},"error":{"code":code,"message":message}}),
                };
                timeout(Duration::from_secs(10),send(&mut ws,&mut channel,reply)).await??;
                continue;
            }
        };
        let frame = match frame {
            Message::Binary(encrypted)
                if device.is_none() && chat_upload.streaming() && !mux.enabled() =>
            {
                let bytes = channel.open_binary(&encrypted)?;
                chat_upload
                    .stream_bytes(&mut ws, &mut channel, &host.id, bytes)
                    .await?;
                continue;
            }
            Message::Binary(encrypted) if device.is_none() && mux.enabled() => {
                let bytes = channel.open_binary(&encrypted)?;
                mux.receive(&mut ws, &mut channel, &host, &bytes).await?;
                continue;
            }
            Message::Text(value) => value,
            _ => bail!("Expected an authenticated RPC request"),
        };
        let request: Value = serde_json::from_str(&channel.open_text(&frame)?)?;
        ensure!(
            request["deviceToken"]
                .as_str()
                .is_some_and(|t| utils::memcmp(t.as_bytes(), token.as_bytes())),
            "Invalid request credential"
        );
        if let Some(device) = &device {
            ensure!(
                host.devices
                    .lock()
                    .unwrap()
                    .still_authorized(device, &token)?,
                "Credential has been retired"
            );
        }
        let id = request["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .context("Invalid request id")?;
        let method = request["method"]
            .as_str()
            .context("Missing RPC method")?
            .to_owned();
        ensure!(
            frame.len() <= ordinary_limit
                || (device.is_none()
                    && method == "github.uploadAttachment"
                    && host.github_writes.can_upload())
                || (device.is_none()
                    && frame.len() <= EDIT_FRAME
                    && host.scoped_edit_frame(Some(&method)))
                || (device.is_none()
                    && method == "bots.avatar.upload"
                    && host.bots.as_ref().is_some_and(|g| g.accepts_avatar()))
                || (method == "aiVault.prepareSessionHandoffPrompt"
                    && !host.prepare_session_handoff.is_empty())
                || (method == "aiVault.listSessions" && !host.share_session_history.is_empty())
                || (method == "aiVault.resolveSessionTitles"
                    && !host.share_session_titles.is_empty())
                || (host.artifact_publishers.enabled()
                    && artifacts::publish::WRITE.contains(&method.as_str()))
                || (method == "files.formatText" && host.formatters.enabled())
                || (host.cleanup.enabled()
                    && matches!(
                        method.as_str(),
                        "workspaceCleanup.scan"
                            | "workspaceCleanup.scanStream"
                            | "workspaceCleanup.reportUnsavedEditors"
                    )),
            "RPC frame too large"
        );
        let params = request.get("params").cloned().unwrap_or(json!({}));
        let operation_id = id.to_owned();
        let worker = Arc::clone(&host);
        let caller = device.clone();
        let _request = host.restart_impact.request(&method);
        let answer = if browser.active() {
            // Keep reading this socket for disconnects instead of blocking on
            // another RPC while the local window is waiting for a decision.
            Err(browser_review::BUSY)
        } else if matches!(
            method.as_str(),
            "repo.cloneCancellable" | "repo.cloneCancel"
        ) {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                match cloning.request(worker, id, &method, params) {
                    Ok(None) => continue,
                    Ok(Some(result)) => Ok(result),
                    Err(fault) => Err(fault),
                }
            }
        } else if cloning.active() {
            Err(("clone_busy", "Wait for this clone or cancel it first"))
        } else if matches!(method.as_str(), "browser.openUrl" | "browser.tabCreate") {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                match browser.start(worker, id, &method, params) {
                    Ok(()) => continue,
                    Err(fault) => Err(fault),
                }
            }
        } else if method == restart_impact::METHOD {
            restart_impact::query(&host, caller.is_some(), &params)
        } else if matches!(
            method.as_str(),
            "agentTeams.prepareLaunch" | "agentTeams.tmuxCompat"
        ) {
            #[cfg(unix)]
            {
                match (&host.agent_teams, caller.is_none()) {
                    (Some(team), true) => team.request(&host.store, &method, &params).await,
                    _ => Err(shares::DENIED),
                }
            }
            #[cfg(windows)]
            {
                Err(shares::DENIED)
            }
        } else if matches!(
            method.as_str(),
            "agentCliUpdate.check" | "agentCliUpdate.run" | "agentCliUpdate.subscribe"
        ) || agent_updates::handles_policy(&method)
        {
            match (&host.agent_updates, caller.is_none()) {
                (Some(service), true) => match method.as_str() {
                    "agentCliUpdate.check" => service.check(&params).await,
                    "agentCliUpdate.run" => service.run(&params).await,
                    _ if agent_updates::handles_policy(&method) => {
                        service.policy_query(&method, &params).await
                    }
                    _ if !(params.is_null()
                        || params.as_object().is_some_and(|o| o.is_empty())) =>
                    {
                        Err(shares::INVALID)
                    }
                    _ if update_events.is_some() => Err((
                        "subscription_limit",
                        "Agent CLI update subscription already active",
                    )),
                    _ => {
                        update_events = Some((id.to_owned(), service.subscribe()));
                        terminal_stream::emit(
                            &mut ws,
                            &mut channel,
                            &host.id,
                            id,
                            json!({"agent":null}),
                        )
                        .await?;
                        continue;
                    }
                },
                _ => Err(shares::DENIED),
            }
        } else if method == "host.declareAccount" {
            if host.record_desktop_accounts {
                let instance = presence
                    .as_ref()
                    .and_then(peer_desktops::Session::installation)
                    .map(str::to_owned);
                let mut previous = account_installation.clone();
                let desktop = caller.is_none();
                let (reply, next) = tokio::task::spawn_blocking(move || {
                    let answer = worker.devices.lock().unwrap().declare_account(
                        params,
                        &mut previous,
                        instance.as_deref(),
                        desktop,
                    );
                    (answer, previous)
                })
                .await?;
                account_installation = next;
                reply
            } else {
                Err(shares::DENIED)
            }
        } else if matches!(method.as_str(), "host.declareClient" | "host.peerDesktops") {
            match (&mut presence, &caller) {
                (Some(client), None) => client.query(&method, params),
                _ => Err(shares::DENIED),
            }
        } else if matches!(method.as_str(), "preflight.check" | "gitlab.diagnoseAuth") {
            if caller.is_some() || !host.share_host_diagnostics {
                Err(shares::DENIED)
            } else {
                host.preflight
                    .query(host.store.profile_dir(), &method, &params)
                    .await
            }
        } else if method == "preflight.refreshAgents" {
            if caller.is_some() || !worker.share_host_diagnostics {
                Err(shares::DENIED)
            } else {
                agent_path::query(&worker, params).await
            }
        } else if matches!(
            method.as_str(),
            "preflight.detectRemoteAgents" | "preflight.detectRemoteWindowsTerminalCapabilities"
        ) {
            if caller.is_some()
                || !host.share_host_diagnostics
                || !host.ssh_targets.can_connect()
                || (method == "preflight.detectRemoteWindowsTerminalCapabilities"
                    && !host.share_host_targets)
            {
                Err(shares::DENIED)
            } else {
                host.ssh_targets.inspect(&method, &params).await
            }
        } else if git_inspection::cleanup::handles(&method) {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                match cleanup_session.request(&host, id, &method, &params).await {
                    Ok(None) => continue,
                    Ok(Some(value)) => Ok(value),
                    Err(fault) => Err(fault),
                }
            }
        } else if method == "workspaceCleanup.reportUnsavedEditors" {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                host.cleanup
                    .report(&host.store, cleanup_session.id, &params)
            }
        } else if method == "files.formatText" {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                host.formatters.request(&host.store, &params).await
            }
        } else if auto_name::handles(&method) {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                worker.auto_name.query(&worker.store, &method, params).await
            }
        } else if workspace_space::handles(&method) {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                match space
                    .request(&host.workspace_space, id, &method, &params)
                    .await
                {
                    Ok(None) => continue,
                    Ok(Some(value)) => Ok(value),
                    Err(fault) => Err(fault),
                }
            }
        } else if matches!(method.as_str(), history::READ | history::RELEASE) {
            match (&host.history, caller.is_some()) {
                (Some(service), false) => {
                    match history::consumer(&params, method == history::RELEASE) {
                        Ok(Some(consumer)) if method == history::RELEASE => {
                            history_reads.release(consumer);
                            service.current().await.map(|_| json!({"released":true}))
                        }
                        Ok(consumer) => match history_reads.read(service, id, consumer).await {
                            Ok(None) => continue,
                            Ok(Some(value)) => Ok(json!(value)),
                            Err(fault) => Err(fault),
                        },
                        Err(fault) => Err(fault),
                    }
                }
                _ => Err(shares::DENIED),
            }
        } else if method == "ssh.browseDir" {
            if caller.is_some() || !host.ssh_targets.can_browse() {
                Err(shares::DENIED)
            } else {
                host.ssh_targets.inspect(&method, &params).await
            }
        } else if method == "ssh.updateTarget" {
            if caller.is_some() {
                Err(shares::DENIED)
            } else if host.ssh_moves.matches(&params) {
                let id = params["targetId"].as_str().unwrap().to_owned();
                let changing = Arc::clone(&host);
                let request = params.clone();
                let moved = tokio::task::spawn_blocking(move || {
                    changing.ssh_moves.apply(&changing.store, &request)
                })
                .await
                .map_err(|_| anyhow::anyhow!("SSH update interrupted"))?;
                match moved {
                    Ok(Some(mut result)) => {
                        result["target"]["connected"] =
                            host.ssh_targets.connected_after_move(&id).await.into();
                        Ok(result)
                    }
                    // A fresh host may approve a replay and independent label edits at the same address.
                    Ok(None) if host.ssh_targets.can_label() => {
                        host.ssh_targets.update_label(&host.store, &params).await
                    }
                    Ok(None) => Err(shares::DENIED),
                    Err(e) => Err(e),
                }
            } else if host.ssh_targets.can_label() {
                host.ssh_targets.update_label(&host.store, &params).await
            } else {
                Err(shares::DENIED)
            }
        } else if method == "ssh.removeTarget" {
            if caller.is_some() || !host.ssh_targets.can_remove() {
                Err(shares::DENIED)
            } else {
                host.ssh_targets.remove(&host.store, &params).await
            }
        } else if matches!(method.as_str(), "ssh.connect" | "ssh.getState") {
            if caller.is_some() || !host.ssh_targets.can_connect() {
                Err(shares::DENIED)
            } else {
                host.ssh_targets.query(&method, &params).await
            }
        } else if matches!(method.as_str(), "files.watch" | "files.unwatch") {
            if caller.is_some() || !host.watches.enabled() {
                Err(shares::DENIED)
            } else if method == "files.unwatch" {
                match params["subscriptionId"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                {
                    None => Err(shares::INVALID),
                    Some(key) if watch.as_ref().is_some_and(|w| w.subscription == key) => {
                        let id = watch.take().unwrap().unsubscribe().await?;
                        terminal_stream::emit(
                            &mut ws,
                            &mut channel,
                            &host.id,
                            &id,
                            json!({"type":"end"}),
                        )
                        .await?;
                        Ok(json!({"unsubscribed":true}))
                    }
                    _ => Err(shares::DENIED),
                }
            } else if watch.is_some() {
                Err((
                    "watch_limit",
                    "A file watch is already active on this connection",
                ))
            } else {
                match files::watch::Watch::start(worker, id, &params) {
                    Ok(w) => {
                        terminal_stream::emit(
                            &mut ws,
                            &mut channel,
                            &host.id,
                            id,
                            json!({"type":"starting","subscriptionId":w.subscription}),
                        )
                        .await?;
                        watch = Some(w);
                        continue;
                    }
                    Err(fault) => Err(fault),
                }
            }
        } else if matches!(
            method.as_str(),
            "clipboard.startImageUpload"
                | "clipboard.appendImageUploadChunk"
                | "clipboard.commitImageUpload"
                | "clipboard.abortImageUpload"
                | "clipboard.saveImageAsTempFile"
                | "ruca.clipboard.release"
        ) {
            if caller.is_some() || worker.clipboard.is_none() {
                Err(shares::DENIED)
            } else {
                let (session, result) = tokio::task::spawn_blocking(move || {
                    let reply = image_upload.request(
                        worker.clipboard.as_ref().expect("enabled"),
                        &method,
                        params,
                    );
                    (image_upload, reply)
                })
                .await?;
                image_upload = session;
                result
            }
        } else if skills::handles(&method) {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                let (state, result) = tokio::task::spawn_blocking(move || {
                    let result =
                        skill_upload.request(&worker.store, &worker.skills, &method, params);
                    (skill_upload, result)
                })
                .await?;
                skill_upload = state;
                result
            }
        } else if method == "agentSessionAttachment.uploadStream" {
            if caller.is_some() || worker.receive_chat_attachments.is_empty() || mux.enabled() {
                Err(shares::DENIED)
            } else if let Some(fault) = chat_upload
                .start_stream(&mut ws, &mut channel, &host.id, id, &params)
                .await?
            {
                Err(fault)
            } else {
                continue;
            }
        } else if matches!(
            method.as_str(),
            "agentSessionAttachment.uploadStart"
                | "agentSessionAttachment.uploadAppend"
                | "agentSessionAttachment.uploadCommit"
                | "agentSessionAttachment.uploadAbort"
        ) {
            if caller.is_some() || worker.receive_chat_attachments.is_empty() {
                Err(shares::DENIED)
            } else {
                let (state, result) = tokio::task::spawn_blocking(move || {
                    let result = chat_upload.request(&worker, &method, &params);
                    (chat_upload, result)
                })
                .await?;
                chat_upload = state;
                result
            }
        } else if files::terminal_links::handles(&method) {
            if caller.is_some() || !worker.terminal_files.enabled() {
                Err(shares::DENIED)
            } else {
                let (state, result) = tokio::task::spawn_blocking(move || {
                    let result =
                        terminal_file_links.request(&worker, &method, &params, &operation_id);
                    (terminal_file_links, result)
                })
                .await?;
                terminal_file_links = state;
                result
            }
        } else if files::resume::is_method(&method)
            || method == "files.createDirNoClobber"
                && (params.get("folderRoot").is_some() || params.get("folderProof").is_some())
        {
            if caller.is_some() || !worker.resumable_uploads.enabled() {
                Err(shares::DENIED)
            } else {
                let socket = resume.id;
                tokio::task::spawn_blocking(move || {
                    worker
                        .resumable_uploads
                        .request(&worker.store, socket, &method, &params)
                })
                .await?
            }
        } else if matches!(
            method.as_str(),
            "files.saveBegin"
                | "files.uploadBegin"
                | "files.uploadCommit"
                | "files.saveChunk"
                | "files.saveCommit"
                | "files.saveAbort"
                | "files.writeBase64"
        ) {
            if caller.is_some()
                || (worker.uploads.is_empty()
                    && (worker.edits.is_empty()
                        || matches!(method.as_str(), "files.uploadBegin" | "files.uploadCommit")))
            {
                Err(shares::DENIED)
            } else {
                let (state, result) = tokio::task::spawn_blocking(move || {
                    let result = upload.request(&worker, &method, &params);
                    (upload, result)
                })
                .await?;
                upload = state;
                result
            }
        } else if matches!(
            method.as_str(),
            "jira.status" | "jira.readStatus" | "jira.testConnection"
        ) {
            match &host.jira {
                Some(grant) if device.is_none() => grant.connection(&method, params).await,
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "jira.listIssueTypes" | "jira.listCreateFields" | "jira.getProjectStatusOrder"
        ) {
            match &host.jira {
                Some(grant) if device.is_none() => grant.project_read(&method, params).await,
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "jira.listAssignableUsers"
                | "jira.listFavouriteFilters"
                | "jira.searchUsers"
                | "jira.listProjects"
                | "jira.listPriorities"
        ) {
            match &host.jira {
                Some(grant) if device.is_none() => grant.site_read(&method, params).await,
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "jira.lookupIssueSummary"
                | "jira.listTransitions"
                | "jira.addIssueComment"
                | "jira.createIssue"
                | "jira.updateIssue"
        ) {
            match &host.jira {
                Some(grant) if device.is_none() && method == "jira.createIssue" => {
                    grant.create_issue(params).await
                }
                Some(grant) if device.is_none() && method == "jira.updateIssue" => {
                    grant.write_fields(params).await
                }
                Some(grant) if device.is_none() && method == "jira.addIssueComment" => {
                    grant.post_comment(params).await
                }
                Some(grant) if device.is_none() => grant.read_issue(&method, params).await,
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "jira.generateIssueSummary" | "jira.cancelGenerateIssueSummary"
        ) {
            match &host.jira_summary {
                Some(grant) if caller.is_none() => {
                    match grant.handle(&mut draft, id, &method, params) {
                        Ok(Some(reply)) => Ok(reply),
                        Ok(None) => continue,
                        Err(e) => Err(e),
                    }
                }
                _ => Err(shares::DENIED),
            }
        } else if method == "jira.attachmentImage" {
            match &host.jira {
                Some(grant) if device.is_none() && grant.has_images() => grant.image(params).await,
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "jira.getIssue" | "jira.issueComments" | "jira.listIssues" | "jira.searchIssues"
        ) {
            match &host.jira {
                Some(grant) if device.is_none() => grant.cards(&method, params).await,
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "jira.getIssueStream" | "jira.issueCommentsStream" | "ruca.jira.cancelStream"
        ) {
            match &host.jira {
                Some(grant) if device.is_none() => {
                    if method == "ruca.jira.cancelStream" {
                        jira.cancel(&params)
                    } else {
                        match jira.start(grant, id, params, method == "jira.issueCommentsStream") {
                            Ok(()) => continue,
                            Err(fault) => Err(fault),
                        }
                    }
                }
                _ => Err(shares::DENIED),
            }
        } else if matches!(
            method.as_str(),
            "git.discoverCommitMessageModels"
                | "git.generateCommitMessage"
                | "git.generatePullRequestFields"
                | "git.cancelGenerateCommitMessage"
                | "git.cancelGeneratePullRequestFields"
        ) {
            if caller.is_some() || !host.drafts.enabled() {
                Err(shares::DENIED)
            } else if method == "git.discoverCommitMessageModels" {
                host.drafts.models(&host.store, params).await
            } else if method.starts_with("git.cancel") {
                host.drafts.cancel(&method, params)
            } else {
                match draft.start(&host, &method, id, params) {
                    Ok(()) => continue,
                    Err(e) => Err(e),
                }
            }
        } else if observations::handles(&method) {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                match observation.handle(&host, id, &method, params) {
                    Ok(None) => continue,
                    Ok(Some(v)) => Ok(v),
                    Err(e) => Err(e),
                }
            }
        } else if method == "terminal.multiplex" {
            if caller.is_some()
                || chat_upload.streaming()
                || (host.terminals.is_empty() && host.terminal_controls.is_empty())
            {
                Err(shares::DENIED)
            } else {
                match mux.start(id, &params) {
                    Ok(()) => {
                        terminal_stream::emit(
                            &mut ws,
                            &mut channel,
                            &host.id,
                            id,
                            json!({"type":"ready"}),
                        )
                        .await?;
                        continue;
                    }
                    Err(e) => Err(e),
                }
            }
        } else if method == "terminal.openInputSession" {
            if caller.is_some() || host.terminal_controls.is_empty() {
                Err(shares::DENIED)
            } else {
                mux.open_input(&host, params).await
            }
        } else if method == "terminal.restoreFit"
            || (method == "terminal.resizeForClient" && params.get("rucaGuarded").is_some())
        {
            if caller.is_some() || host.terminal_controls.is_empty() {
                Err(shares::DENIED)
            } else {
                fits.request(worker, operation_id, &method, &params).await
            }
        } else if method == "terminal.updateViewport" {
            if caller.is_some() || host.terminal_controls.is_empty() {
                Err(shares::DENIED)
            } else {
                mux.viewport(&host, params).await
            }
        } else if method == "terminal.ackOutput" {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                streams.ack(&params)
            }
        } else if method == "agent.wait" {
            if caller.is_some() {
                Err(shares::DENIED)
            } else {
                match agent_waits.start(worker, id, params) {
                    Ok(()) => continue,
                    Err(fault) => Err(fault),
                }
            }
        } else if method == "terminal.recoverPane" {
            if caller.is_some() || !host.terminal_panes.enabled() {
                Err(shares::DENIED)
            } else {
                let result = tokio::task::spawn_blocking(move || {
                    worker.terminal_panes.recover(&worker.store, params)
                })
                .await?;
                result.map(|(handle, reply)| {
                    streams.recovered(handle);
                    reply
                })
            }
        } else if method == "terminal.wait" {
            if caller.is_some() || (host.terminals.is_empty() && host.terminal_controls.is_empty())
            {
                Err(shares::DENIED)
            } else {
                terminals::active::wait(worker, params).await
            }
        } else if matches!(
            method.as_str(),
            "terminal.subscribe" | "terminal.subscribeBytes" | "terminal.unsubscribe"
        ) {
            if device.is_some() || (host.terminals.is_empty() && host.terminal_controls.is_empty())
            {
                Err(shares::DENIED)
            } else if method == "terminal.unsubscribe" {
                streams
                    .unsubscribe(&mut ws, &mut channel, &host, &params)
                    .await?
            } else {
                match streams
                    .subscribe(
                        &mut ws,
                        &mut channel,
                        &host,
                        id,
                        &params,
                        method == "terminal.subscribeBytes",
                    )
                    .await?
                {
                    None => continue,
                    Some(fault) => Err(fault),
                }
            }
        } else if matches!(
            method.as_str(),
            "pairing.provisionRelay" | "pairing.getEndpoints"
        ) && let Some(b) = &basis
        {
            b.mobile_rpc(&method, &params)
                .await
                .map_err(|_| ("relay_unavailable", "Relay credential operation failed"))
        } else {
            let directory = Arc::clone(&directory);
            let file_reads = Arc::clone(&file_reads);
            tokio::task::spawn_blocking(move || {
                if method == "workspaceCleanup.orcaChatHistoryDiskUsage" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.chat_history_usage.query(&params);
                }
                if method == ruca_remote::cleanup::OLD_CHATS {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.old_chats.query(&params);
                }
                if matches!(
                    method.as_str(),
                    "workspaceCleanup.preview"
                        | "workspaceCleanup.runNow"
                        | "workspaceCleanup.report"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    if method == "workspaceCleanup.runNow" {
                        return worker.cleanup.run_now(&worker.store, params);
                    }
                    if method == "workspaceCleanup.report" {
                        return worker.cleanup.last(&worker.store, &params);
                    }
                    return worker.cleanup.query(&worker.store, true, &params);
                }
                if matches!(
                    method.as_str(),
                    "orchestration.federationAttachStart"
                        | "orchestration.federationPull"
                        | "orchestration.federationImport"
                        | "orchestration.federationAck"
                        | "orchestration.federationShow"
                        | "orchestration.federationFleetSnapshot"
                        | "orchestration.federationRead"
                        | "orchestration.federationReadOutput"
                        | "orchestration.federationStop"
                        | "orchestration.federationRetain"
                        | "orchestration.federationRelease"
                ) {
                    if caller.is_some() || !worker.persistent_identity {
                        return Err(shares::DENIED);
                    }
                    return orchestration::federation::receive(&worker, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "orchestration.peerMailDeliver"
                        | "orchestration.peerMailPull"
                        | "orchestration.peerMailAck"
                        | "orchestration.peerMailReturn"
                ) {
                    if caller.is_some() || !worker.persistent_identity {
                        return Err(shares::DENIED);
                    }
                    return peer_mail::dialog::receive(&worker, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "pairedServerAsks.introduce" | "ruca.peerMail"
                ) {
                    if caller.is_some() || !worker.persistent_identity {
                        return Err(shares::DENIED);
                    }
                    return if method == "ruca.peerMail" {
                        peer_mail::receive(&worker, params)
                    } else if params.get("rootSession").is_some() {
                        introductions::allowances::introduce(&worker, params)
                    } else {
                        introductions::receive(&worker, params)
                    };
                }
                if matches!(
                    method.as_str(),
                    "ruca.ssh.readDirectory" | "files.browseServerDir"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let browse = worker.browse_root.as_ref().ok_or(shares::DENIED)?;
                    return if method == "files.browseServerDir" {
                        browse.read_server(&params)
                    } else {
                        browse.read(&params)
                    };
                }
                if method == "ssh.addTarget" {
                    if caller.is_some() || !worker.ssh_additions.enabled() {
                        return Err(shares::DENIED);
                    }
                    return worker.ssh_additions.add(&worker.store, &params);
                }
                if method == "pairing.exchangeTicket" {
                    let id = caller
                        .as_deref()
                        .ok_or(("permission_denied", "Mobile invite required"))?;
                    return worker
                        .devices
                        .lock()
                        .unwrap()
                        .exchange(id, &params)
                        .map_err(|e| match e.to_string().as_str() {
                            "invalid_params" => ("invalid_params", "Expected a device token"),
                            "ticket_exchange_pending" => {
                                ("ticket_exchange_pending", "Another exchange is in progress")
                            }
                            "ticket_window_closed" => {
                                ("ticket_window_closed", "Invite exchange window has closed")
                            }
                            "device_token_in_use" => {
                                ("device_token_in_use", "Device token already in use")
                            }
                            "not_a_ticket" => ("not_a_ticket", "Credential is not an invite"),
                            _ => ("internal_error", "Could not exchange the ticket"),
                        });
                }
                if matches!(
                    method.as_str(),
                    "repo.saveSparsePreset" | "repo.removeSparsePreset"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.sparse_edits.query(&worker.store, &method, &params);
                }
                if method == "hostedReview.forBranch" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.hosted_branches.for_branch(
                        &worker.store,
                        &params,
                        worker.hosted_branch_ttl,
                    );
                }
                if matches!(
                    method.as_str(),
                    "hostedReview.create" | "hostedReview.getCreationEligibility"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return if method == "hostedReview.create" {
                        let answer = worker.hosted_reviews.create_one(&worker.store, &params)?;
                        worker.hosted_branches.after_create(&params, &answer);
                        Ok(answer)
                    } else {
                        worker.hosted_eligibility.preview(&worker.store, &params)
                    };
                }
                if method == "hostedReview.createStacked" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let answer = worker.hosted_stacks.create(&worker.store, &params)?;
                    worker.hosted_branches.after_create(&params, &answer);
                    return Ok(answer);
                }
                if method == "repo.setBaseRef" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.base_edits.query(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "repo.setHidden" | "repo.reorder" | "repo.rm" | "worktree.activate"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.catalog_edits.query(&worker.store, &method, &params);
                }
                if agents::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return agents::query(&worker, &method, params);
                }
                if agent_chat::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.agent_chats.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if run_mail::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.run_mail.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if method == "orchestration.run" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return orchestration::coordinate(&worker, params);
                }
                if orchestration::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.runs.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if schedules::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.schedules.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if managed::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .managed
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .query(&method, params);
                }
                if bot_tools::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .bot_tools
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .query(&method, params);
                }
                if google::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .google
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .query(&method, params);
                }
                if plugins::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.plugins.query(&worker.store, &method, params);
                }
                if bot_admin::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.bot_admin.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if bots::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .bots
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .query(&method, params);
                }
                if matches!(
                    method.as_str(),
                    "webhooks.list"
                        | "webhooks.card"
                        | "webhooks.calls"
                        | "webhooks.pause"
                        | "webhooks.call"
                        | "webhooks.check"
                        | "webhooks.sample"
                        | "webhooks.delete"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .webhooks
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .query(&method, &params);
                }
                if matches!(
                    method.as_str(),
                    "runtime.automaticWork.status" | "runtime.automaticWork.resume"
                ) {
                    let resume = method == "runtime.automaticWork.resume";
                    if caller.is_some()
                        || !worker.share_automatic_work
                        || (resume && !worker.allow_resume_automatic_work)
                    {
                        return Err(shares::DENIED);
                    }
                    if params.as_object().is_none_or(|fields| !fields.is_empty()) {
                        return Err(shares::INVALID);
                    }
                    return scheduler_state(&worker, resume);
                }
                if matches!(
                    method.as_str(),
                    "gitlab.listLabels" | "gitlab.listAssignableUsers"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    use ruca_workspace::gitlab::selected_item::ProjectOptions;
                    let (grant, opts) = if method == "gitlab.listLabels" {
                        (&worker.gitlab_labels, ProjectOptions::Labels)
                    } else {
                        (
                            &worker.gitlab_assignable_users,
                            ProjectOptions::AssignableUsers,
                        )
                    };
                    return grant.options(&worker.store, &params, opts);
                }
                use ruca_workspace::gitlab::selected_item::ListKind;
                let gitlab_list = match method.as_str() {
                    "gitlab.listIssues" => Some((&worker.gitlab_issue_list, ListKind::Issues)),
                    "gitlab.listMRs" => Some((&worker.gitlab_mr_list, ListKind::MergeRequests)),
                    "gitlab.listWorkItems" => {
                        Some((&worker.gitlab_work_item_list, ListKind::WorkItems))
                    }
                    _ => None,
                };
                if let Some((grant, kind)) = gitlab_list {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return grant.list(&worker.store, &params, kind);
                }
                if matches!(
                    method.as_str(),
                    "gitlab.addIssueComment" | "gitlab.addMRComment"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    use ruca_workspace::gitlab::Resource;
                    let (grant, resource) = if method == "gitlab.addIssueComment" {
                        (&worker.gitlab_issue_notes, Resource::Issue)
                    } else {
                        (&worker.gitlab_mr_notes, Resource::MergeRequest)
                    };
                    return grant.comment(&worker.store, &params, resource);
                }
                if method == "gitlab.addMRInlineComment" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .gitlab_inline_notes
                        .inline_comment(&worker.store, &params);
                }
                if method == "gitlab.mergeMR" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.gitlab_merges.merge_mr(&worker.store, &params, || {
                        worker.hosted_branches.invalidate_project(&params)
                    });
                }
                if matches!(
                    method.as_str(),
                    "gitlab.todos" | "gitlab.jobTrace" | "gitlab.retryJob"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return match method.as_str() {
                        "gitlab.todos" => worker.gitlab_todos.todos(&worker.store, &params),
                        "gitlab.jobTrace" => worker.gitlab_traces.trace(&worker.store, &params),
                        _ => worker.gitlab_retries.retry(&worker.store, &params),
                    };
                }
                if matches!(
                    method.as_str(),
                    "github.repoSlug"
                        | "github.repoUpstream"
                        | "github.listIssues"
                        | "github.listWorkItems"
                        | "github.countWorkItems"
                        | "github.issue"
                        | "github.workItem"
                        | "github.workItemDetails"
                        | "github.project.workItemDetailsBySlug"
                        | "github.workItemByOwnerRepo"
                        | "github.prForBranch"
                        | "github.prComments"
                        | "github.listLabels"
                        | "github.listAssignableUsers"
                        | "github.prFileContents"
                        | "github.rateLimit"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let grants = match method.as_str() {
                        "github.prFileContents" => &worker.github_pr_files,
                        "github.rateLimit" => &worker.github_quota,
                        "github.listLabels" | "github.listAssignableUsers" => {
                            &worker.github_field_options
                        }
                        _ => &worker.github_items,
                    };
                    return grants.items(&worker.store, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "github.uploadAttachment"
                        | "github.createIssue"
                        | "github.updateIssue"
                        | "github.project.updateIssueBySlug"
                        | "github.project.updatePullRequestBySlug"
                        | "github.project.addIssueCommentBySlug"
                        | "github.project.updateIssueCommentBySlug"
                        | "ruca.github.editComment"
                        | "github.addIssueComment"
                        | "github.updatePR"
                        | "github.updatePRState"
                        | "github.project.deleteIssueCommentBySlug"
                        | "ruca.github.deleteComment"
                        | "github.updatePRTitle"
                        | "github.addPRReviewComment"
                        | "github.addPRReviewCommentReply"
                        | "github.markPRDraft"
                        | "github.markPRReadyForReview"
                        | "github.requestPRReviewers"
                        | "github.removePRReviewers"
                        | "github.resolveReviewThread"
                        | "github.setPRCommentReaction"
                        | "github.setPRFileViewed"
                        | "github.setPRAutoMerge"
                        | "github.rerunPRChecks"
                        | "github.mergePR"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.github_writes.query(&worker.store, &method, params);
                }
                if method == "gitlab.rateLimit" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let grant = worker.gitlab_quota.as_ref().ok_or(shares::DENIED)?;
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Query {
                        host: Option<String>,
                        #[serde(default)]
                        force: bool,
                    }
                    let q: Query = serde_json::from_value(params)
                        .map_err(|_| ("invalid_params", "Invalid GitLab quota options"))?;
                    return grant
                        .read(&worker.store, q.host.as_deref(), q.force)
                        .map_err(|e| match e.kind() {
                            std::io::ErrorKind::WouldBlock => {
                                ("gitlab_busy", "A GitLab quota read is in progress")
                            }
                            _ => shares::DENIED,
                        });
                }
                if method == "gitlab.updateMR" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .gitlab_mr_updates
                        .update_mr(&worker.store, &params, || {
                            worker.hosted_branches.invalidate_project(&params)
                        });
                }
                if method == "gitlab.createIssue" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.gitlab_issue_creation.create_issue(
                        &worker.store,
                        &params,
                        &operation_id,
                    );
                }
                if method == "gitlab.updateIssue" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .gitlab_issue_updates
                        .update_issue(&worker.store, &params);
                }
                if method == "gitlab.updateMRState" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .gitlab_mr_state
                        .update_state(&worker.store, &params, || {
                            worker.hosted_branches.invalidate_project(&params)
                        });
                }
                if method == "gitlab.updateMRReviewers" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .gitlab_reviewers
                        .update_reviewers(&worker.store, &params);
                }
                if method == "gitlab.resolveMRDiscussion" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.gitlab_discussions.resolve(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "gitlab.workItemByPath" | "gitlab.workItemDetails"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let detail = method == "gitlab.workItemDetails";
                    let grant = if detail {
                        &worker.gitlab_item_details
                    } else {
                        &worker.gitlab_items
                    };
                    return grant.query(&worker.store, &params, detail);
                }
                if matches!(
                    method.as_str(),
                    "hostedReview.detectProvider" | "github.repoIssueSource"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.forge.query(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "git.taskFolderStatus" | "git.taskFolderMemberDiff"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.task_folders.query(&worker.store, &method, &params);
                }
                if method == "github.project.listAccessible" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.github_project_discovery.query(&worker.store, params);
                }
                if matches!(
                    method.as_str(),
                    "github.project.updateItemField" | "github.project.clearItemField"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .github_project_field_edits
                        .edit(&worker.store, &method, params);
                }
                if method == "github.project.viewTable" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .github_project_tables
                        .query(&worker.store, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "github.project.listViews" | "github.project.resolveRef"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .github_project_views
                        .query(&worker.store, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "github.project.listIssueTypesBySlug"
                        | "github.project.updateIssueTypeBySlug"
                        | "github.project.listLabelsBySlug"
                        | "github.project.listAssignableUsersBySlug"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let grant = if method == "github.project.listIssueTypesBySlug" {
                        &worker.github_issue_types
                    } else if method == "github.project.updateIssueTypeBySlug" {
                        &worker.github_type_edits
                    } else {
                        &worker.github_field_options
                    };
                    return grant.project_options(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "github.prCheckDetails" | "github.prChecks" | "github.prMergeQueueStatus"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let grants = match method.as_str() {
                        "github.prChecks" => &worker.github_checks,
                        "github.prMergeQueueStatus" => &worker.github_merge_queue,
                        _ => &worker.github_check_details,
                    };
                    return grants.query(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "aiVault.searchSessions" | "aiVault.searchStatus" | "aiVault.setSearchEnabled"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return session_search::query(&worker, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "aiVault.prepareSessionHandoff" | "aiVault.prepareSessionHandoffPrompt"
                ) {
                    if caller.is_some() || worker.prepare_session_handoff.is_empty() {
                        return Err(shares::DENIED);
                    }
                    return session_handoff::query(&worker, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "aiVault.prepareSessionResume" | "aiVault.deleteSession"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.session_archive.as_ref().ok_or(shares::DENIED)?.call(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if method == "aiVault.listSessions" {
                    if caller.is_some() || worker.share_session_history.is_empty() {
                        return Err(shares::DENIED);
                    }
                    let unavailable = (
                        "session_unavailable",
                        "Could not read the stored session history",
                    );
                    let chats = ruca_sessions::Store::at(worker.store.profile_dir())
                        .and_then(|s| s.chats())
                        .map_err(|_| unavailable)?;
                    return chats
                        .vault_list(params, Some(&worker.share_session_history))
                        .map_err(|e| {
                            if e.kind() == std::io::ErrorKind::InvalidInput {
                                shares::INVALID
                            } else {
                                unavailable
                            }
                        });
                }
                if method == "aiVault.resolveSessionTitles" {
                    if caller.is_some() || worker.share_session_titles.is_empty() {
                        return Err(shares::DENIED);
                    }
                    let rows = params["requests"]
                        .as_array()
                        .filter(|v| v.len() <= 64)
                        .ok_or(shares::INVALID)?;
                    let requests = rows
                        .iter()
                        .cloned()
                        .map(serde_json::from_value)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| shares::INVALID)?;
                    let unavailable = (
                        "session_unavailable",
                        "Could not read stored session titles",
                    );
                    let chats = ruca_sessions::Store::at(worker.store.profile_dir())
                        .and_then(|s| s.chats())
                        .map_err(|_| unavailable)?;
                    let titles = chats
                        .session_titles(&requests, Some(&worker.share_session_titles))
                        .map_err(|e| {
                            if e.kind() == std::io::ErrorKind::InvalidInput {
                                shares::INVALID
                            } else {
                                unavailable
                            }
                        })?;
                    return Ok(json!({"titles":titles}));
                }
                if method == "repo.searchRefs" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.repo_refs.search_refs(
                        &worker.store,
                        &params,
                        capabilities.ref_selectors,
                    );
                }
                if matches!(
                    method.as_str(),
                    "agentSessionAttachment.read" | "agentSessionAttachment.readTextChunk"
                ) {
                    if caller.is_some() || worker.share_chat_attachments.is_empty() {
                        return Err(shares::DENIED);
                    }
                    return chat_upload::read(&worker, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "pairedServerAsks.allowances"
                        | "pairedServerAsks.allow"
                        | "pairedServerAsks.disallow"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return introductions::allowances::query(&worker, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "pairedServerAsks.list" | "pairedServerAsks.decide"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return introductions::cards(&worker, &method, params);
                }
                if method == "linear.resolveCurrentIssue" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_context.resolve(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "linear.listCustomViews"
                        | "linear.getCustomView"
                        | "linear.listCustomViewIssues"
                        | "linear.listCustomViewProjects"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.query(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "linear.listProjects"
                        | "linear.agentProjectList"
                        | "linear.getProject"
                        | "linear.listProjectIssues"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .linear_views
                        .projects(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "linear.listIssues" | "linear.agentIssueList" | "linear.mcpListIssues"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    if method == "linear.mcpListIssues"
                        || (method == "linear.listIssues"
                            && ruca_workspace::linear::shared_views::McpList::requested_by(&params))
                    {
                        return worker.linear_views.mcp_issues(&worker.store, &params);
                    }
                    return worker.linear_views.issue_list(
                        &worker.store,
                        method == "linear.agentIssueList",
                        &params,
                    );
                }
                if matches!(
                    method.as_str(),
                    "linear.addIssueComment" | "linear.issueAddComment"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.post_comment(
                        &worker.store,
                        &worker.linear_context,
                        &method,
                        params,
                    );
                }
                if matches!(
                    method.as_str(),
                    "linear.commentEdit" | "linear.commentDelete"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.change_comment(
                        &worker.store,
                        method == "linear.commentEdit",
                        params,
                    );
                }
                if matches!(
                    method.as_str(),
                    "linear.issueContext"
                        | "linear.createIssue"
                        | "linear.issueCreate"
                        | "linear.createProject"
                        | "linear.updateIssue"
                        | "linear.saveIssue"
                        | "linear.issueAttachLink"
                        | "linear.issueRelationWrite"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.change(&worker.store, &method, params);
                }
                if method == "linear.issueUpdateTask" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.update_task(
                        &worker.store,
                        &worker.linear_context,
                        params,
                    );
                }
                if method == "linear.issueSetState" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.set_issue_state(
                        &worker.store,
                        &worker.linear_context,
                        params,
                    );
                }
                if method == "linear.issueComments" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.comments(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "linear.getIssue" | "linear.searchIssues" | "linear.agentSearchIssues"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.issues(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "linear.listTeams"
                        | "linear.teamStates"
                        | "linear.teamLabels"
                        | "linear.teamMembers"
                        | "linear.agentTeamList"
                        | "linear.agentTeamMembers"
                        | "linear.agentTeamStates"
                        | "linear.agentTeamLabels"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    if method.starts_with("linear.agent") {
                        return worker
                            .linear_views
                            .agent_teams(&worker.store, &method, &params);
                    }
                    return worker.linear_views.teams(&worker.store, &method, &params);
                }
                if method == "repo.update" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.github_login.update(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "github.listBindableAccounts" | "github.validateAccountBinding"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .github_accounts
                        .query(&worker.store, &method, &params);
                }
                if matches!(method.as_str(), "linear.status" | "linear.testConnection") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.status(
                        &worker.store,
                        &params,
                        method == "linear.testConnection",
                    );
                }
                if method == "linear.selectWorkspace" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.linear_views.select(&worker.store, &params);
                }
                if method == "stats.summary" {
                    if caller.is_some() || !worker.share_activity_stats {
                        return Err(shares::DENIED);
                    }
                    if !(params.is_null() || params.as_object().is_some_and(|p| p.is_empty())) {
                        return Err(shares::INVALID);
                    }
                    return ruca_workspace::activity_stats::summary(worker.store.profile_dir())
                        .map(|s| json!(s))
                        .map_err(|_| {
                            (
                                "stats_unavailable",
                                "Could not read the host activity counters",
                            )
                        });
                }
                if method == "diagnostics.memory" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return match &worker.worktree_memory {
                        Some(scope) => scope.read(&worker.store, worker.memory.as_ref(), &params),
                        None => memory::Memory::read(worker.memory.as_ref(), &params),
                    };
                }
                if method == "repo.issueCommandWrite" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.issue_edits.query(&worker.store, &method, &params);
                }
                if matches!(method.as_str(), "repo.hooks" | "repo.hooksCheck") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    if params.get("createSource").is_some() && worker.hook_sources.is_enabled() {
                        return worker.hook_sources.source(&worker.store, &method, &params);
                    }
                    return worker.repo_hooks.query(&worker.store, &method, &params);
                }
                if method == "repo.issueCommandRead" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.issue_commands.query(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "repo.setupScriptImports" | "repo.baseRefDefault" | "repo.sparsePresets"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.repo_settings.query(&worker.store, &method, &params);
                }
                if matches!(method.as_str(), "git.remoteCommitUrl" | "git.remoteFileUrl") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .git_links
                        .source_link(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "ruca.git.commitActionPreview" | "git.cherryPick" | "git.revert"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.commit_action.as_ref().ok_or(shares::DENIED)?.call(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if matches!(
                    method.as_str(),
                    "git.completeMerge"
                        | "git.sequencerContinue"
                        | "git.abortMerge"
                        | "git.abortRebase"
                        | "git.continueRebase"
                        | "git.sequencerAbort"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.git_sequence.apply(&worker.store, &method, &params);
                }
                if matches!(
                    method.as_str(),
                    "git.localBaseBranchSyncStatus"
                        | "git.syncLocalBaseBranch"
                        | "git.undoLocalBaseBranchSync"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .local_base_sync
                        .query(&worker.store, &method, &params);
                }
                if method == "git.commit" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.commits.apply(&worker.store, &params);
                }
                if method == "git.resolveConflict" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.conflicts.apply(&worker.store, &params);
                }
                if matches!(method.as_str(), "git.discard" | "git.bulkDiscard") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.discard.query(&worker.store, &method, &params);
                }
                if matches!(method.as_str(), "git.fastForward" | "git.pull") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.branch_advances.query(
                        &worker.store,
                        params,
                        (method == "git.pull").then_some(&worker.fetches),
                    );
                }
                if method == "git.checkout" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.branch_switches.checkout(&worker.store, params);
                }
                if method == "git.switchBranch" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.branch_switches.switch_branch(&worker.store, &params);
                }
                if method == "git.createBranch" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.branch_creates.create_branch(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "git.stage" | "git.unstage" | "git.bulkStage" | "git.bulkUnstage"
                ) {
                    if caller.is_some() || worker.git_index.is_empty() {
                        return Err(shares::DENIED);
                    }
                    return worker.git_index.edit_index(
                        &worker.store,
                        &method,
                        &params,
                        &worker.git_index_protected,
                    );
                }
                if matches!(
                    method.as_str(),
                    "git.status"
                        | "git.mutationInFlight"
                        | "git.conflictOperation"
                        | "git.atRiskLocalFiles"
                        | "git.submoduleStatus"
                        | "git.upstreamStatus"
                        | "git.checkIgnored"
                        | "git.refs"
                        | "git.branchCompare"
                        | "git.diff"
                        | "git.branchDiff"
                        | "git.commitCompare"
                        | "git.history"
                        | "git.localBranches"
                        | "git.commitDiff"
                        | "git.blame"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let reply = worker.git.query(
                        &worker.store,
                        &method,
                        &params,
                        [&worker.files, &worker.edits],
                        &worker.search_grants,
                    )?;
                    return Ok(capabilities.git_result(&method, reply));
                }
                if matches!(
                    method.as_str(),
                    "projectGroup.list"
                        | "projectGroup.checkHooks"
                        | "projectGroup.update"
                        | "projectGroup.updateMany"
                        | "projectGroup.moveProject"
                        | "projectGroup.create"
                        | "projectGroup.delete"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.project_groups.query(&worker.store, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "projectGroup.scanNested" | "projectGroup.importNested"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .nested_projects
                        .query(&worker.store, &method, &params);
                }
                if matches!(method.as_str(), "worktree.archive" | "worktree.restore") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    {
                        let selected = if method == "worktree.archive" {
                            &worker.archive_worktree
                        } else {
                            &worker.restore_worktree
                        };
                        return selected
                            .as_ref()
                            .ok_or(shares::DENIED)?
                            .call(&worker.store, params);
                    }
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    return Err(shares::DENIED);
                }
                if method == "worktree.rm" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    return worker
                        .remove_worktree
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .remove(&worker.store, params);
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    return Err(shares::DENIED);
                }
                if matches!(
                    method.as_str(),
                    "git.fetch"
                        | "worktree.prefetchCreateBase"
                        | "worktree.resolvePrBase"
                        | "worktree.resolveMrBase"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.fetches.query(&worker.store, &method, &params);
                }
                if method == "worktree.create" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .create_worktree
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .create(
                            &worker.store,
                            &worker.caller_parents,
                            &worker.terminals,
                            params,
                        );
                }
                if method == "worktree.resolveCallerParent" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.caller_parents.caller_parent(
                        &worker.store,
                        &worker.terminals,
                        params,
                    );
                }
                if method == "worktree.set" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.worktree_annotations.edit(&worker.store, params);
                }
                if method == "worktree.persistSortOrder" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.worktree_order.persist(&worker.store, params);
                }
                if method == "worktree.lineageList" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.worktree_lineage.list(&worker.store, &params);
                }
                if method == "worktree.listRetiredNames" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .retired_worktrees
                        .retired_names(&worker.store, &params);
                }
                if method == "worktree.detectedList" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.detected_worktrees.detected(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "settings.getAgentLaunch" | "settings.mutateAgentLaunch"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.agent_settings.query(&worker.store, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "settings.getTerminalQuickCommands" | "settings.updateTerminalQuickCommands"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.quick.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if method == "usage.call" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .usage
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .query(&worker.store, params);
                }
                if worktree_ps::marks::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.activity_marks.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if method == "worktree.ps" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.worktree_ps.query(
                        &worker.store,
                        &params,
                        worker.activity_marks.as_ref(),
                    );
                }
                if method == "worktree.previewNestedRemoval" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.removal_previews.query(&worker.store, &params);
                }
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                if matches!(
                    method.as_str(),
                    "workspacePorts.kill" | "workspacePorts.killHost"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.port_stops.stop(&worker.store, &method, &params);
                }
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                if method == "workspacePorts.probePage" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.page_probes.probe(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "workspacePorts.scan" | "workspacePorts.scanHost"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.port_scans.scan(&worker.store, &method, &params);
                }
                if method == "environment.doctor" {
                    if caller.is_some() || worker.diagnostics.is_empty() {
                        return Err(shares::DENIED);
                    }
                    return worker.diagnostics.diagnose(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "artifacts.mobileAvailability"
                        | "artifacts.mobileList"
                        | "ruca.artifacts.mobilePreview"
                ) {
                    let id = caller.as_deref().ok_or(shares::DENIED)?;
                    if !worker
                        .devices
                        .lock()
                        .unwrap()
                        .paired_phone(id)
                        .map_err(|_| shares::DENIED)?
                    {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .phone_artifacts
                        .dispatch(&worker.store, id, &method, &params);
                }
                if method.starts_with("artifacts.") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    if artifacts::publish::managed(&method) {
                        return worker.artifact_publishers.dispatch(
                            &worker.store,
                            &method,
                            &params,
                        );
                    }
                    return worker.artifacts.dispatch(&worker.store, &method, &params);
                }
                if mcp_servers::handles(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.mcp_servers.query(&worker.store, &method, &params);
                }
                if method == "files.hostPathsExist" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.host_paths.query(&worker.store, &params);
                }
                let binary = method == "files.readChunk" || files::is_preview(&method);
                if binary || files::is_search(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let selector = params["worktree"].as_str().ok_or(shares::INVALID)?;
                    let (grants, protected) = if binary {
                        (&worker.binary_files, &worker.binary_protected)
                    } else {
                        let grants = [&worker.files, &worker.edits]
                            .into_iter()
                            .find(|grants| grants.0.iter().any(|s| s.matches(selector)))
                            .ok_or(shares::DENIED)?;
                        (grants, &worker.search_grants.protected)
                    };
                    let share = grants
                        .0
                        .iter()
                        .find(|s| s.matches(selector))
                        .ok_or(shares::DENIED)?;
                    if !binary && !worker.search_grants.allowed.contains(&share.id) {
                        return Err(shares::DENIED);
                    }
                    return files::inspect(
                        &worker.store,
                        share,
                        protected,
                        &method,
                        &params,
                        &operation_id,
                    );
                }
                if method == "ruca.files.copyDirectory" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.directory_copies.apply(&worker.store, &params);
                }
                if method == "ruca.files.renameDirectory"
                    || method == "files.rename" && worker.directory_moves.matches(&params)
                {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.directory_moves.apply(&worker.store, &params);
                }
                if method == "ruca.files.deleteDirectory"
                    || method == "files.delete" && worker.directory_deletions.matches(&params)
                {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.directory_deletions.apply(&worker.store, &params);
                }
                if method == "files.delete" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.exact_deletions.apply(&worker.store, &params);
                }
                if matches!(method.as_str(), "files.copy" | "files.rename") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let selector = params["worktree"].as_str().ok_or(shares::INVALID)?;
                    let share = worker
                        .transfers
                        .0
                        .iter()
                        .find(|s| s.matches(selector))
                        .ok_or(shares::DENIED)?;
                    return files::inspect(
                        &worker.store,
                        share,
                        &worker.transfer_protected,
                        &method,
                        &params,
                        &operation_id,
                    );
                }
                if files::is_create(&method) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.creates.query(
                        &worker.store,
                        &method,
                        &params,
                        files::Access::Create(&worker.create_protected),
                    );
                }
                if matches!(
                    method.as_str(),
                    "files.read"
                        | "ruca.files.diskSignature"
                        | "files.readDir"
                        | "files.stat"
                        | "files.write"
                        | "files.writeIfUnchanged"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let editable = params["worktree"]
                        .as_str()
                        .is_some_and(|s| worker.edits.0.iter().any(|g| g.matches(s)));
                    if matches!(
                        method.as_str(),
                        "files.write" | "files.writeIfUnchanged" | "ruca.files.diskSignature"
                    ) && !editable
                    {
                        return Err(shares::DENIED);
                    }
                    let grants = if editable {
                        &worker.edits
                    } else {
                        &worker.files
                    };
                    let through = params
                        .get("resolveSymlinks")
                        .map(|v| v.as_bool().ok_or(shares::INVALID))
                        .transpose()?
                        .unwrap_or(false);
                    let result = if through {
                        worker.file_links.query(
                            &worker.store,
                            grants,
                            &method,
                            &params,
                            &worker.search_grants,
                            (&directory, &operation_id),
                        )
                    } else {
                        grants.query(
                            &worker.store,
                            &method,
                            &params,
                            if method == "files.readDir" {
                                files::Access::Directory(
                                    &directory,
                                    &operation_id,
                                    &worker.search_grants,
                                )
                            } else if editable {
                                files::Access::Edit(&worker.edit_permissions, &file_reads)
                            } else {
                                files::Access::Read
                            },
                        )
                    };
                    if method == "files.readDir" && result.is_err() {
                        directory.forget(&params);
                    }
                    return result;
                }
                if matches!(
                    method.as_str(),
                    "terminal.inspectProcess" | "terminal.agentStatus" | "terminal.isRunningAgent"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.active_terminals.inspect(
                        &worker.store,
                        [&worker.terminals, &worker.terminal_controls],
                        &method,
                        params,
                    );
                }
                if method == "terminal.create" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .terminal_start
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .create(&worker.store, &worker.id, &params);
                }
                if matches!(
                    method.as_str(),
                    "terminal.resolveActive" | "terminal.resolveIdentity"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    let scopes = [&worker.terminals, &worker.terminal_controls];
                    return if method == "terminal.resolveActive" {
                        worker
                            .active_terminals
                            .resolve(&worker.store, scopes, &params)
                    } else {
                        worker
                            .active_terminals
                            .identity(&worker.store, scopes, &params)
                    };
                }
                if matches!(
                    method.as_str(),
                    "terminalDaemon.limit" | "terminalDaemon.setLimit"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.terminal_limit.as_ref().ok_or(shares::DENIED)?.query(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if method == "ruca.terminal.recoveryStatus" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.terminal_recovery.query(&worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "ruca.worktree.sleepPreview" | "worktree.sleep" | "ruca.worktree.sleepCancel"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.workspace_sleep.as_ref().ok_or(shares::DENIED)?.call(
                        &worker.store,
                        &method,
                        params,
                    );
                }
                if matches!(
                    method.as_str(),
                    "ruca.terminal.stopPreview" | "terminal.stop"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .terminal_stop_set
                        .as_ref()
                        .ok_or(shares::DENIED)?
                        .call(&worker.store, &method, params);
                }
                if method == "terminal.stopExact" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return terminals::stop_exact(&worker.terminal_stops, &worker.store, &params);
                }
                if matches!(
                    method.as_str(),
                    "terminal.list"
                        | "terminal.resetInputModes"
                        | "session.readTerminalScrollback"
                        | "terminal.show"
                        | "terminal.read"
                        | "terminal.send"
                        | "terminal.resizeForClient"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return terminals::query(
                        &worker.terminals,
                        &worker.terminal_controls,
                        &worker.store,
                        &method,
                        &params,
                        &operation_id,
                    );
                }
                let probe = params["probe"] == true;
                if method == "activity.list" {
                    if !params.as_object().is_some_and(|p| p.is_empty()) {
                        return Err(("invalid_params", "Unexpected activity parameters"));
                    }
                    if !worker.share_activity {
                        return Err((
                            "permission_denied",
                            "Activity sharing is disabled on this host",
                        ));
                    }
                    return activity::list(&worker.store)
                        .map_err(|_| ("internal_error", "Could not read local activity"));
                }
                if matches!(
                    method.as_str(),
                    "host.wsl.isAvailable"
                        | "ruca.host.terminalCapabilities"
                        | "host.wsl.listDistros"
                        | "ssh.listEditableTargets"
                        | "ssh.listRemovedTargetLabels"
                        | "ssh.listTargets"
                        | "ssh.listTargetSummaries"
                ) && (caller.is_some() || !worker.share_host_targets)
                {
                    return Err(shares::DENIED);
                }
                if method == "repo.checkCloneTarget" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker
                        .clone_parents
                        .check_clone_target(&worker.store, &params);
                }
                if method == "repo.clone" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.repo_clone.clone_repo(&worker.store, params);
                }
                if method == "repo.create" {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.repo_create.create(&worker.store, params);
                }
                if matches!(method.as_str(), "repo.add" | "repo.addRemote") {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return if method == "repo.add" {
                        worker.repo_add.add(&worker.store, params)
                    } else {
                        files::nested_projects::registration::unserved(params)
                    };
                }
                if matches!(
                    method.as_str(),
                    "folderWorkspace.list"
                        | "folderWorkspace.show"
                        | "folderWorkspace.getPathStatus"
                        | "folderWorkspace.update"
                        | "folderWorkspace.delete"
                        | "folderWorkspace.create"
                ) {
                    if caller.is_some() {
                        return Err(shares::DENIED);
                    }
                    return worker.folders.query(&worker.store, &method, params);
                }
                if matches!(
                    method.as_str(),
                    "preflight.installedAgents"
                        | "preflight.detectAgents"
                        | "preflight.agentModels"
                ) {
                    if caller.is_some() || !worker.share_host_diagnostics {
                        return Err(shares::DENIED);
                    }
                    if method == "preflight.agentModels" {
                        return worker.preflight.agent_models(
                            &worker.store,
                            &worker.diagnostics,
                            &worker.agent_path,
                            params,
                        );
                    }
                    return if method == "preflight.detectAgents" && params.get("project").is_some()
                    {
                        worker.diagnostics.project_launch_context(
                            &worker.store,
                            &params,
                            &worker.agent_path,
                        )
                    } else {
                        worker.diagnostics.installed_agents(
                            &worker.store,
                            &params,
                            method == "preflight.installedAgents",
                            &worker.agent_path,
                        )
                    };
                }
                if matches!(
                    method.as_str(),
                    "ruca.host.terminalCapabilities"
                        | "host.pwsh.isAvailable"
                        | "host.gitBash.isAvailable"
                ) && (caller.is_some() || !worker.share_host_diagnostics)
                {
                    return Err(shares::DENIED);
                }
                if matches!(method.as_str(), "reference.list" | "reference.find")
                    && (caller.is_some() || !worker.share_references)
                {
                    return Err(shares::DENIED);
                }
                let mut result = catalog::query(
                    &worker.store,
                    &worker.id,
                    &method,
                    params,
                    worker.share_reference_origins,
                    caller.is_none().then_some(&worker.project_groups),
                )?;
                if matches!(
                    method.as_str(),
                    "ssh.listTargets" | "ssh.listTargetSummaries" | "ssh.listEditableTargets"
                ) {
                    worker.ssh_targets.annotate(&worker.store, &mut result)?;
                }
                if method == "status.get" && !probe {
                    result["deviceScope"] = json!(if caller.is_some() {
                        "mobile"
                    } else {
                        "runtime"
                    });
                    if let Some(id) = caller {
                        result["pairedDeviceId"] = json!(id);
                        result["capabilities"] =
                            json!(["pairing.ticket-exchange.v1", ruca_remote::MOBILE_ARTIFACTS]);
                    }
                    if let Some(updates) = &worker.agent_updates
                        && result["deviceScope"] == "runtime"
                    {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        caps.push(json!("agent-cli-update.v1"));
                        if updates.shares_availability() {
                            caps.push(json!(ruca_remote::agent_chat::AVAILABILITY));
                        }
                        caps.extend(updates.policy_capabilities());
                    }
                    #[cfg(unix)]
                    if worker.agent_teams.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("agent-teams.tmux.v1"));
                    }
                    if worker.repo_hooks.is_enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::CHECKOUT_HOOKS));
                    }
                    if worker.hook_sources.is_enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::SOURCE_HOOKS));
                    }
                    if result["deviceScope"] == "runtime" {
                        for (grants, cap) in [
                            (&worker.hosted_reviews, "hostedReview.create.v1"),
                            (&worker.hosted_branches, "hostedReview.forBranch.v1"),
                            (
                                &worker.hosted_eligibility,
                                "hostedReview.getCreationEligibility.v1",
                            ),
                        ] {
                            if grants.enabled() {
                                result["capabilities"]
                                    .as_array_mut()
                                    .unwrap()
                                    .push(json!(cap));
                            }
                        }
                    }
                    if worker.hosted_stacks.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("hostedReview.createStacked.v1"));
                    }
                    if worker.github_merge_queue.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.prMergeQueueStatus.v1"));
                    }
                    if result["deviceScope"] == "runtime"
                        && (!worker.share_server_asks.is_empty()
                            || !worker.decide_server_asks.is_empty())
                    {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        caps.push(json!("pairedServerAsks.list.v1"));
                        if !worker.decide_server_asks.is_empty() {
                            caps.push(json!("pairedServerAsks.decide.v1"));
                        }
                    }
                    if result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        if worker
                            .agent_chats
                            .as_ref()
                            .is_some_and(|grants| grants.has_chats())
                        {
                            caps.push(json!("ruca.watch.chat.v1"));
                        }
                        if worker.runs.is_some() {
                            caps.push(json!("ruca.watch.runs.v1"));
                        }
                        for (grants, name) in [
                            (&worker.github_items, "ruca.github.items.v1"),
                            (&worker.github_quota, "ruca.github.quota.v1"),
                            (&worker.github_pr_files, "ruca.github.files.v1"),
                            (&worker.github_field_options, "ruca.github.fields.v1"),
                        ] {
                            if grants.enabled() {
                                caps.push(json!(name));
                            }
                        }
                        if worker.github_writes.can_upload() {
                            caps.push(json!(ruca_remote::github_change::IMAGE));
                        }
                        if worker.github_writes.enabled() {
                            caps.push(json!(ruca_remote::github_change::CAPABILITY));
                        }
                        if worker.clipboard.is_some() {
                            caps.push(json!(ruca_transport::catalog::CLIPBOARD_IMAGE_UPLOAD));
                        }
                        if worker.gitlab_retries.enabled() {
                            caps.push(json!("ruca.gitlab.retryJob.v1"));
                        }
                        if worker.gitlab_quota.is_some() {
                            caps.push(json!("gitlab.rateLimit.v1"));
                        }
                        if worker.linear_views.changes_enabled() {
                            caps.push(json!(ruca_remote::linear_change::WRITE));
                        }
                        if worker.linear_views.context_enabled() {
                            caps.push(json!(ruca_remote::linear_change::READ));
                        }
                        if let Some(bot_admin) = &worker.bot_admin {
                            caps.push(json!(ruca_remote::bot_admin::CAPABILITY));
                            if bot_admin.can_remove_bots() {
                                caps.push(json!(ruca_remote::bot_admin::REMOVE_EMPTY));
                            }
                        }
                        if worker.cleanup.enabled() {
                            caps.push(json!(ruca_remote::cleanup::SCANS));
                        }
                        if worker.restart_impact.enabled() {
                            caps.push(json!(ruca_remote::restart_impact::CAPABILITY));
                        }
                        if worker.task_folders.status_enabled() {
                            caps.push(json!(ruca_remote::TASK_FOLDER_STATUS));
                        }
                        if worker.task_folders.diff_enabled() {
                            caps.push(json!(ruca_remote::TASK_FOLDER_DIFF));
                        }
                        if worker.chat_history_usage.enabled() {
                            caps.push(json!(ruca_remote::cleanup::CHAT_HISTORY_USAGE));
                        }
                        if worker.old_chats.enabled() {
                            caps.push(json!(ruca_remote::cleanup::OLD_CHAT_INVENTORY));
                        }
                        if worker.cleanup.runnable() {
                            caps.push(json!(ruca_remote::cleanup::ARCHIVE));
                        }
                        if worker.discard.enabled() {
                            caps.push(json!("ruca.git.discard.v1"));
                        }
                        if !worker.git_sequence.is_empty() {
                            caps.push(json!(ruca_transport::catalog::GIT_SEQUENCE));
                        }
                        if worker.local_base_sync.enabled() {
                            caps.push(json!(ruca_remote::local_base_sync::CAPABILITY));
                        }
                        if let Some(mail) = &worker.run_mail {
                            caps.extend(mail.capabilities());
                        }
                        if let Some(marks) = &worker.activity_marks {
                            caps.extend(marks.capabilities());
                        }
                        if worker.commit_action.is_some() {
                            caps.push(json!(ruca_transport::catalog::APPROVED_COMMIT_ACTION));
                        }
                        if worker.branch_advances.enabled() {
                            caps.push(json!("ruca.git.advance.v1"));
                        }
                        if let Some(installation) = &worker.managed {
                            installation.capabilities(caps);
                        }
                        if worker.bot_tools.is_some() {
                            caps.push(json!(ruca_remote::bot_tools::CAPABILITY));
                        }
                        if worker.google.is_some() {
                            caps.push(json!(ruca_remote::google::CAPABILITY));
                        }
                        if worker.plugins.catalogs_enabled() {
                            caps.push(json!(ruca_remote::plugins::CATALOG));
                        }
                        if worker.plugins.panels_enabled() {
                            caps.push(json!(ruca_remote::plugins::PANELS));
                        }
                        if worker.plugins.enabled() {
                            caps.push(json!(ruca_remote::plugins::CAPABILITY));
                        }
                        caps.extend(worker.agent_settings.capabilities());
                        if let Some(quick) = &worker.quick {
                            caps.push(json!(ruca_remote::settings::QUICK_READ));
                            if quick.writable() {
                                caps.push(json!(ruca_remote::settings::QUICK_EDIT));
                            }
                        }
                        if worker.share_activity_stats {
                            caps.push(json!("stats.summary.v1"));
                        }
                        if worker.share_host_diagnostics {
                            caps.push(json!("preflight.installedAgents.v1"));
                            caps.push(json!("preflight.check.v1"));
                            if worker.preflight.has_models() {
                                caps.push(json!(ruca_remote::preflight::CAPABILITY));
                            }
                            if worker.preflight.gitlab_enabled() {
                                caps.push(json!("gitlab.diagnoseAuth.v1"));
                            }
                            caps.push(json!("preflight.refreshAgents.report.v1"));
                            if !worker.diagnostics.is_empty() {
                                caps.push(json!("preflight.detectAgents.project.v1"));
                            }
                        }
                        if worker.share_session_search {
                            caps.push(json!("aiVault.searchSessions.v1"));
                        }
                        if worker.share_session_search || worker.manage_session_search {
                            caps.push(json!("aiVault.searchStatus.v1"));
                        }
                        if worker.manage_session_search {
                            caps.push(json!("aiVault.setSearchEnabled.v1"));
                        }
                        if let Some(archive) = &worker.session_archive {
                            archive.capabilities(caps);
                        }
                        if !worker.prepare_session_handoff.is_empty() {
                            caps.push(json!("aiVault.session-handoff.v1"));
                        }
                        if !worker.share_session_history.is_empty() {
                            caps.push(json!("aiVault.v1"));
                            caps.push(json!("aiVault.listSessions.v1"));
                        }
                        if !worker.share_session_titles.is_empty() {
                            caps.push(json!("aiVault.session-titles.v1"));
                            caps.push(json!("aiVault.resolveSessionTitles.v1"));
                        }
                        if worker.browse_root.is_some() {
                            caps.push(json!("files.browseServerDir.v1"));
                        }
                        if worker.record_desktop_accounts {
                            caps.push(json!("host.declareAccount.v1"));
                        }
                        if worker.peer_desktops.is_some() {
                            caps.extend([
                                json!("host.declareClient.v1"),
                                json!("host.peerDesktops.v1"),
                            ]);
                        }
                        if worker.persistent_identity {
                            caps.push(json!("ruca.peerIntroductions.v1"));
                            caps.push(json!(ruca_remote::PEER_MAIL_REPLIES));
                        }
                        if worker.persistent_identity
                            && !worker.require_server_introductions.is_empty()
                            && !worker.server_allowance_edits.is_empty()
                        {
                            caps.push(json!("pairedServerAsks.introduce.v1"));
                        }
                        if !worker.share_server_allowances.is_empty() {
                            caps.push(json!("pairedServerAsks.allowances.v1"));
                        }
                        if !worker.server_allowance_edits.is_empty() {
                            caps.extend([
                                json!("pairedServerAsks.allow.v1"),
                                json!("pairedServerAsks.disallow.v1"),
                            ]);
                        }
                    }
                    if worker.github_field_options.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("github.project.listLabelsBySlug.v1"),
                            json!("github.project.listAssignableUsersBySlug.v1"),
                        ]);
                    }
                    if result["deviceScope"] == "runtime" {
                        for (g, name) in [
                            (&worker.gitlab_issue_list, "gitlab.listIssues.v1"),
                            (&worker.gitlab_mr_list, "gitlab.listMRs.v1"),
                            (&worker.gitlab_work_item_list, "gitlab.listWorkItems.v1"),
                            (&worker.gitlab_issue_notes, "gitlab.addIssueComment.v1"),
                            (&worker.gitlab_mr_notes, "gitlab.addMRComment.v1"),
                            (&worker.gitlab_inline_notes, "gitlab.addMRInlineComment.v1"),
                            (&worker.gitlab_todos, "ruca.gitlab.todos.v1"),
                            (&worker.gitlab_traces, "ruca.gitlab.jobTrace.v1"),
                            (&worker.gitlab_labels, "gitlab.listLabels.v1"),
                            (&worker.gitlab_merges, "gitlab.mergeMR.v1"),
                            (&worker.gitlab_mr_updates, "gitlab.updateMR.v1"),
                            (&worker.gitlab_issue_creation, "gitlab.createIssue.v1"),
                            (&worker.gitlab_issue_updates, "gitlab.updateIssue.v1"),
                            (&worker.gitlab_mr_state, "gitlab.updateMRState.v1"),
                            (&worker.gitlab_reviewers, "gitlab.updateMRReviewers.v1"),
                            (
                                &worker.gitlab_assignable_users,
                                "gitlab.listAssignableUsers.v1",
                            ),
                        ] {
                            if g.enabled() {
                                result["capabilities"]
                                    .as_array_mut()
                                    .unwrap()
                                    .push(json!(name));
                            }
                        }
                    }
                    if worker.github_login.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("repo.update.ghAccount.v1"));
                    }
                    if worker.gitlab_discussions.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("gitlab.resolveMRDiscussion.v1"));
                    }
                    if worker.gitlab_item_details.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("gitlab.workItemDetails.v1"));
                    }
                    if worker.gitlab_items.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("gitlab.workItemByPath.v1"));
                    }
                    if result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        if worker.forge.providers_enabled() {
                            caps.push(json!(ruca_remote::REVIEW_PROVIDER));
                        }
                        if worker.forge.issues_enabled() {
                            caps.push(json!(ruca_remote::GITHUB_ISSUE_SOURCE));
                        }
                    }
                    if worker.github_project_discovery.enabled()
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.project.listAccessible.v1"));
                    }
                    if worker.github_project_field_edits.enabled()
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("github.project.updateItemField.v1"),
                            json!("github.project.clearItemField.v1"),
                        ]);
                    }
                    if worker.github_project_tables.enabled() && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.project.viewTable.v1"));
                    }
                    if worker.github_project_views.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("github.project.listViews.v1"),
                            json!("github.project.resolveRef.v1"),
                        ]);
                    }
                    if worker.github_type_edits.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.project.updateIssueTypeBySlug.v1"));
                    }
                    if worker.github_issue_types.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.project.listIssueTypesBySlug.v1"));
                    }
                    if worker.github_checks.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.prChecks.v1"));
                    }
                    if worker.github_check_details.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("github.prCheckDetails.v1"));
                    }
                    if worker.nested_projects.enabled() && result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        caps.push(json!("projectGroup.scanNested.v1"));
                        if worker.nested_projects.imports() {
                            caps.push(json!("projectGroup.importNested.v1"));
                        }
                    }
                    if worker.project_groups.enabled() && result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        caps.extend([
                            json!("projectGroup.list.v1"),
                            json!("projectGroup.checkHooks.v1"),
                        ]);
                        if worker.project_groups.can_move() {
                            caps.push(json!("projectGroup.moveProject.v1"));
                        }
                        if worker.project_groups.manageable() {
                            caps.extend([
                                json!("projectGroup.create.v1"),
                                json!("projectGroup.delete.v1"),
                            ]);
                        }
                        if worker.project_groups.editable() {
                            caps.extend([
                                json!("projectGroup.update.v1"),
                                json!("projectGroup.updateMany.v1"),
                            ]);
                        }
                    }
                    if result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(worker.catalog_edits.capabilities());
                    }
                    if result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(worker.skills.capabilities());
                    }
                    if result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(agents::capabilities(&worker));
                    }
                    if let Some(chats) = &worker.agent_chats
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(chats.capabilities());
                    }
                    if let Some(runs) = &worker.runs
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(runs.capabilities());
                    }
                    if let Some(schedules) = &worker.schedules
                        && result["deviceScope"] == "runtime"
                    {
                        let capabilities = result["capabilities"].as_array_mut().unwrap();
                        capabilities.push(json!(ruca_remote::schedules::CAPABILITY));
                        if schedules.can_cancel() {
                            capabilities.push(json!(ruca_remote::schedules::CANCEL_RUN));
                        }
                    }
                    if let Some(bots) = &worker.bots
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(bots.capabilities());
                    }
                    if let Some(webhooks) = &worker.webhooks
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(webhooks.capabilities());
                    }
                    if worker.repo_refs.is_enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!(ruca_transport::catalog::SEARCH_QUALIFIED_REFS),
                            json!(ruca_transport::catalog::SEARCH_CANONICAL_REFS),
                        ]);
                    }
                    if worker.terminal_files.enabled() && result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        caps.push(json!(ruca_transport::catalog::APPROVED_TERMINAL_LINKS));
                        caps.extend(files::terminal_links::METHODS.iter().map(|m| json!(m)));
                        if worker.terminal_files.writable() {
                            caps.push(json!(ruca_transport::catalog::TERMINAL_TEXT_EDIT));
                        }
                    }
                    if !worker.git_links.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("git.remoteCommitUrl.v1"),
                            json!("git.remoteFileUrl.v1"),
                        ]);
                    }
                    if worker.fetches.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("ruca.git.fetchHead.v1"));
                    }
                    if worker.jira_summary.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::jira_tasks::SUMMARY));
                    }
                    if worker.drafts.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("ruca.git.drafts.v1"));
                    }
                    if !worker.git.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("git.readOnly.v1"));
                    }
                    if (!worker.files.is_empty() || !worker.edits.is_empty())
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend([json!("files.readOnly.v1"), json!("files.readDir.paged.v1")]);
                    }
                    if !worker.binary_files.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("files.readChunk.v1"),
                            json!("files.readPreview"),
                            json!("files.readDocPreview"),
                            json!("files.readChatImage"),
                        ]);
                    }
                    if !worker.search_grants.allowed.is_empty()
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("files.search.v1"));
                    }
                    if !worker.share_chat_attachments.is_empty()
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::CHAT_ATTACHMENT_READ));
                    }
                    if worker.directory_deletions.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::DELETE_DIRECTORY));
                    }
                    if worker.directory_moves.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::RENAME_DIRECTORY));
                    }
                    if worker.directory_copies.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::COPY_DIRECTORY));
                    }
                    if !worker.receive_chat_attachments.is_empty()
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!(ruca_transport::catalog::CHAT_UPLOAD),
                            json!(ruca_transport::catalog::CHAT_UPLOAD_STREAM),
                        ]);
                    }
                    if worker.resumable_uploads.can_import_folder()
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::FOLDER_UPLOAD));
                    }
                    if worker.resumable_uploads.can_replace() && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::BINARY_REPLACE));
                    }
                    if worker.resumable_uploads.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::RESUMABLE_UPLOAD));
                    }
                    if !worker.uploads.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!(ruca_transport::catalog::UPLOAD_NEW),
                            json!(ruca_transport::catalog::STAGED_UPLOAD),
                            json!(ruca_transport::catalog::UPLOAD_INLINE),
                        ]);
                    }
                    if !worker.transfers.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("files.transfer.no-clobber.v1"));
                    }
                    if !worker.creates.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("files.create.v1"));
                    }
                    if !worker.edits.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!(ruca_transport::catalog::STAGED_TEXT),
                            json!("files.write.disk-precondition.v1"),
                            json!("files.write.identical-noop.v1"),
                        ]);
                    }
                    if worker.linear_context.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("linear.resolveCurrentIssue.v1"));
                    }
                    if worker.usage.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::usage::CAPABILITY));
                    }
                    if worker.browser_review.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::browser::CAPABILITY));
                    }
                    if worker.worktree_ps.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("worktree.ps.v1"));
                    }
                    if (!worker.terminals.is_empty() || !worker.terminal_controls.is_empty())
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("terminal.readOnly.v1"),
                            json!("ruca.terminal.process.v1"),
                            json!("ruca.terminal.waitExit.v1"),
                            json!("ruca.terminal.scrollback.v1"),
                            json!("terminal.jsonStream.v1"),
                            json!("terminal.byteCursor.v1"),
                            json!(ruca_transport::terminal::CAPABILITY),
                            json!("terminal.ackOutput.v1"),
                        ]);
                    }
                    if worker.watches.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("files.watch.v1"));
                    }
                    if worker.repo_clone.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!(ruca_transport::catalog::APPROVED_REPO_CLONE),
                            json!(ruca_remote::repo_clone::CAPABILITY),
                        ]);
                    }
                    if worker.clone_parents.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_CLONE_CHECK));
                    }
                    if worker.repo_create.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_REPO_CREATE));
                    }
                    if worker.repo_add.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_REPO_ADD));
                    }
                    if worker.folders.can_read() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::FOLDER_SHOW));
                    }
                    if worker.folders.can_create() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("ruca.folderCreation.v1"));
                    }
                    if worker.folders.can_remove() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("ruca.folderRemoval.v1"));
                    }
                    if worker.folders.can_relink() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("ruca.folderRelink.v1"));
                    }
                    if worker.folders.can_edit() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("ruca.folderMetadataUpdate.v1"));
                    }
                    if worker.jira.as_ref().is_some_and(|g| g.has_images())
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::jira_tasks::IMAGE));
                    }
                    if worker.jira.as_ref().is_some_and(|g| g.has_cards())
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::jira_tasks::CAPABILITY));
                    }
                    if worker.jira.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("jira.issueReadStream.v1"));
                    }
                    if worker.ssh_targets.can_connect() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_SSH_CONNECT));
                    }
                    if worker.ssh_targets.can_browse() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_SSH_BROWSE));
                    }
                    if worker.ssh_targets.can_remove() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_SSH_REMOVE));
                    }
                    if worker.ssh_moves.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_SSH_MOVE));
                    }
                    if worker.ssh_additions.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_SSH_ADD));
                    }
                    if worker.ssh_targets.can_label() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_SSH_LABEL));
                    }
                    if worker.terminal_start.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(if worker
                                .terminal_start
                                .as_ref()
                                .is_some_and(|g| g.restore.is_some())
                            {
                                ruca_transport::catalog::APPROVED_LEGACY_RESTORE
                            } else {
                                ruca_transport::catalog::APPROVED_TERMINAL_CREATE
                            }));
                    }
                    if result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        if worker.workspace_sleep.is_some() {
                            caps.push(json!(ruca_transport::catalog::WORKTREE_SLEEP));
                        }
                        if worker.terminal_recovery.enabled() {
                            caps.push(json!(ruca_transport::catalog::TERMINAL_RECOVERY));
                        }
                        if worker.terminal_panes.enabled() {
                            caps.push(json!(ruca_transport::catalog::RECOVER_TERMINAL_PANE));
                        }
                    }
                    if worker.terminal_stop_set.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_transport::catalog::APPROVED_TERMINAL_SET_STOP));
                    }
                    if !worker.terminal_stops.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("terminal.stopExact.v1"));
                    }
                    if let Some(policy) = &worker.terminal_limit
                        && result["deviceScope"] == "runtime"
                    {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .extend(policy.capabilities());
                    }
                    if !worker.terminal_controls.is_empty() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!("terminal.control.v1"),
                            json!(ruca_remote::GUARDED_FIT),
                            json!("terminal.updateViewport.v1"),
                            json!("terminal.openInputSession.v1"),
                            json!("terminal.resetInputModes.v1"),
                        ]);
                    }
                    if worker.host_paths.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::HOST_PATHS));
                    }
                    if worker.auto_name.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(ruca_remote::auto_name::CAPABILITY));
                    }
                    if worker.mcp_servers.enabled() && result["deviceScope"] == "runtime" {
                        let caps = result["capabilities"].as_array_mut().unwrap();
                        caps.push(json!(ruca_remote::mcp_servers::CAPABILITY));
                        if worker.mcp_servers.preview_enabled() {
                            caps.push(json!(ruca_remote::mcp_servers::PREVIEW));
                        }
                    }
                    if worker.workspace_space.enabled() && result["deviceScope"] == "runtime" {
                        result["capabilities"].as_array_mut().unwrap().extend([
                            json!(ruca_remote::workspace_space::CAPABILITY),
                            json!(ruca_remote::workspace_space::STREAM),
                        ]);
                    }
                    if worker.history.is_some() && result["deviceScope"] == "runtime" {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(history::CAPABILITY));
                    }
                    if worker.share_activity {
                        result["capabilities"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!("activity.catalog.v1"));
                    }
                }
                Ok(result)
            })
            .await?
        };
        // The device may have been revoked while reading a folder or parsing a document.
        if answer.is_ok()
            && let Some(phone) = &device
            && matches!(
                request["method"].as_str(),
                Some(
                    "artifacts.mobileAvailability"
                        | "artifacts.mobileList"
                        | "ruca.artifacts.mobilePreview"
                )
            )
        {
            ensure!(
                host.devices
                    .lock()
                    .unwrap()
                    .still_authorized(phone, &token)?,
                "Credential has been retired"
            );
        }
        let mut reply = rpc_reply(&host.id, id, answer);
        if reply["error"]["code"] == git_inspection::BRANCH_EXISTS.0
            && request["method"] == "git.createBranch"
            && let Some(name) = request["params"]["name"].as_str()
        {
            reply["error"] = json!({"code":"runtime_error","message":format!("A local branch named {name} already exists. Switch to that branch instead."),"data":{"existingBranch":name}});
        }
        timeout(Duration::from_secs(15), send(&mut ws, &mut channel, reply)).await??;
    }
}

fn rpc_reply(runtime: &str, id: &str, answer: Result<Value, shares::Fault>) -> Value {
    let meta = json!({"runtimeId":runtime});
    match answer {
        Ok(result) => json!({"id":id,"ok":true,"_meta":meta,"result":result}),
        Err((code, message)) => {
            json!({"id":id,"ok":false,"_meta":meta,"error":{"code":code,"message":message}})
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    #[cfg(unix)]
    if agent_teams::worker()? {
        return Ok(());
    }
    #[cfg(windows)]
    if child_tree::run_worker()? {
        return Ok(());
    }
    if ruca_sessions::run_pty_worker_if_requested() {
        return Ok(());
    }
    let args = Args::parse();
    #[cfg(target_os = "linux")]
    if let Some(Action::Service { command }) = args.action {
        libsodium_rs::ensure_init()?;
        return user_service::execute(command).await;
    }
    ensure!(
        !args.listen.ip().is_unspecified(),
        "Choose the specific IP address that clients should connect to"
    );
    libsodium_rs::ensure_init()?;
    if matches!(&args.action, Some(Action::RelayIdentity)) {
        ensure!(
            args.identity_file.is_some(),
            "Choose --identity-file for a stable relay host"
        )
    } else if args
        .action
        .as_ref()
        .is_some_and(|a| !matches!(a, Action::Cleanup { .. } | Action::Memory { .. }))
    {
        ensure!(
            args.identity_file.as_deref().is_some_and(Path::is_file),
            "Choose an existing --identity-file"
        );
    }
    if let Some(Action::Cleanup { command }) = args.action {
        return git_inspection::cleanup::owner(
            command,
            &args.share_cleanup_worktree,
            &args.allow_cleanup_archive,
        );
    }
    if let Some(Action::Memory { worktrees }) = args.action {
        return memory::owner(&worktrees);
    }
    let foreground = args.ssh_foreground_owner_key.is_some();
    let devices = if foreground {
        ensure!(
            args.action.is_none() && args.listen.ip().is_loopback() && args.listen.port() != 0,
            "SSH foreground mode requires a fixed loopback listener"
        );
        Devices::open_with_key(
            args.identity_file.as_deref(),
            args.ssh_foreground_owner_key.as_deref(),
        )?
    } else {
        Devices::open(args.identity_file.as_deref())?
    };
    if let Some(action) = args.action {
        match action {
            #[cfg(target_os = "linux")]
            Action::Service { .. } => unreachable!("handled before opening host credentials"),
            Action::Memory { .. } | Action::Cleanup { .. } => {
                unreachable!("owner inspection completed before opening host credentials")
            }
            Action::LegacyTerminalRestore { status } => {
                let store = Store::open_default()?;
                let empty = shares::Shares(vec![]);
                let source = args
                    .restore_terminal_source
                    .context("Choose --restore-terminal-source")?;
                let grant = terminals::launch::Grant::open(
                    &store,
                    args.start_terminal,
                    args.terminal_program,
                    args.terminal_arg,
                    Some(source),
                    [&empty; 4],
                    &[args.identity_file.as_deref()],
                )?
                .context("Choose --start-terminal and a permitted provider resume executable")?;
                let (runtime, _) = devices.identity()?;
                let result = if status {
                    grant
                        .records(&store, &runtime)
                        .map(|rows| json!({"legacyRestores":rows}))
                } else {
                    grant.retry(&store, &runtime)
                };
                println!(
                    "{}",
                    result.map_err(|(code, msg)| anyhow::anyhow!("{code}: {msg}"))?
                );
            }
            Action::RelayIdentity => {
                let (_, key) = devices.identity()?;
                let public = key.public_key.as_bytes();
                println!(
                    "{}",
                    json!({"relayHostId":&ruca_relay_client::hash(public)[..16],"publicKeyB64":STANDARD.encode(public)})
                );
            }
            Action::Introductions { command } => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&introductions::run(command, devices).await?)?
                );
            }
            Action::Mail { command } => println!(
                "{}",
                serde_json::to_string_pretty(&peer_mail::run(command, devices).await?)?
            ),
            Action::Federation {
                environment,
                command,
            } => println!(
                "{:#}",
                orchestration::federation::run(devices, environment, command).await?
            ),
            Action::Auth { command } => hosted_account::run(command, devices).await?,
            Action::DesktopAccountClaims => println!(
                "{}",
                serde_json::to_string_pretty(&devices.desktop_accounts()?)?
            ),
            Action::Devices => println!("{}", serde_json::to_string_pretty(&devices.list()?)?),
            Action::Revoke { device_id } => devices.revoke(&device_id)?,
        }
        return Ok(());
    }
    let jira = if let Some(site) = args.share_jira_site.clone() {
        let keys = args.share_jira_issue.clone();
        let reads = args.jira_site_reads.clone();
        Some(tokio::task::spawn_blocking(move || jira::Grant::open(site, keys, reads)).await??)
    } else {
        None
    };
    let server = serve_host(args, devices, Store::open_default()?, jira);
    if foreground {
        let (closed, channel) = tokio::sync::oneshot::channel();
        // SSH pipe EOF also arrives when the controlling client exits abruptly.
        std::thread::spawn(move || {
            use std::io::Read;
            let _ = std::io::stdin().lock().read(&mut [0; 1]);
            let _ = closed.send(());
        });
        tokio::select! { result = server => result, _ = channel => Ok(()) }
    } else {
        server.await
    }
}

async fn serve_host(
    args: Args,
    devices: Devices,
    store: Store,
    jira: Option<jira::Grant>,
) -> Result<()> {
    serve_with_token(args, devices, store, jira, None).await
}

async fn serve_with_token(
    mut args: Args,
    devices: Devices,
    store: Store,
    jira: Option<jira::Grant>,
    service_token: Option<String>,
) -> Result<()> {
    ensure!(
        args.pairing_file.is_some()
            || args.mobile_pairing_file.is_some()
            || args.identity_file.is_some(),
        "Choose --pairing-file, --mobile-pairing-file or an existing identity with paired devices"
    );
    ensure!(
        args.mobile_pairing_file.is_none() || args.mobile_pairing_file != args.pairing_file,
        "Choose different paths for the two access links"
    );
    #[cfg(target_os = "linux")]
    let notify_manager = service_token.is_some();
    let options = std::mem::take(&mut args.google);
    let google = tokio::task::spawn_blocking(move || google::Grants::open(options)).await??;
    let options = std::mem::take(&mut args.bot_tools);
    let profile = store.profile_dir().to_owned();
    let bot_tools =
        tokio::task::spawn_blocking(move || bot_tools::Grants::open(&profile, *options)).await??;
    let listener = TcpListener::bind(args.listen).await?;
    let addr = listener.local_addr()?;
    let (id, key) = devices.identity()?;
    let output_paths = [
        args.identity_file.as_deref(),
        args.pairing_file.as_deref(),
        args.mobile_pairing_file.as_deref(),
        args.relay_token_file.as_deref(),
    ];
    let ssh_moves = ssh_targets::move_address::Moves::open(
        &store,
        &args.allow_move_ssh_target,
        &output_paths,
        args.share_files.iter().chain(&args.repository.share_git),
    )?;
    let pending_ssh = ssh_targets::add::Pending::open(
        &args.allow_add_ssh_target,
        &output_paths,
        args.share_files.iter().chain(&args.repository.share_git),
    )?;
    #[cfg(unix)]
    let agent_teams = agent_teams::Team::open(&args, &store).await?;
    #[cfg(windows)]
    ensure!(
        args.share_agent_team.is_none(),
        "Native team tmux panes require a Unix host"
    );
    let ssh_targets = ssh_targets::Targets::open(
        &store,
        args.connect_ssh_target,
        args.allow_remove_ssh_target,
        args.allow_browse_ssh_target,
        args.allow_label_ssh_target,
    )?;
    let files = shares::Shares::open(&store, &args.share_files)?;
    let artifacts = artifacts::Grants::open(&store, &args.share_artifacts)?;
    let phone_artifacts =
        artifacts::mobile::Grants::open(&store, &devices, &args.share_mobile_artifact)?;
    let artifact_publishers = artifacts::publish::Grants::open(&store, &args.manage_artifact)?;
    let git_links = git_inspection::Grants::open(&store, &args.repository.share_git_links)?;
    let mut git = git_inspection::Grants::open(&store, &args.repository.share_git)?;
    let edits = shares::Shares::open(&store, &args.edit_files)?;
    let uploads = shares::Shares::open(&store, &args.upload_files)?;
    let transfers = shares::Shares::open(&store, &args.transfer_files)?;
    let creates = shares::Shares::open(&store, &args.create_files)?;
    let discard_roots = args
        .repository
        .allow_git_discard
        .chunks_exact(3)
        .map(|v| PathBuf::from(&v[0]))
        .collect();
    let conflict_roots = args
        .repository
        .resolve_git_conflict
        .chunks_exact(3)
        .map(|v| PathBuf::from(&v[0]))
        .collect();
    let directory_transfer_roots: Vec<_> = args
        .allow_copy_directory
        .chunks_exact(3)
        .chain(args.allow_rename_directory.chunks_exact(3))
        .chain(args.allow_delete_directory.chunks_exact(2))
        .map(|p| PathBuf::from(&p[0]))
        .collect();
    let advance_roots: Vec<_> = args
        .repository
        .allow_git_fast_forward
        .chunks_exact(4)
        .map(|v| PathBuf::from(&v[0]))
        .collect();
    let mut update_roots = advance_roots.clone();
    update_roots.extend(
        args.repository
            .allow_git_commit_action
            .chunks_exact(5)
            .chain(args.repository.recover_git_operation.chunks_exact(5))
            .chain(args.repository.allow_local_base_sync.chunks_exact(6))
            .map(|v| PathBuf::from(&v[0])),
    );
    let writable_roots = [
        &args.edit_files,
        &args.create_files,
        &args.transfer_files,
        &directory_transfer_roots,
        &args.upload_files,
        &args.resumable_upload_files,
        &args.replace_upload_files,
        &args.repository.switch_git_branches,
        &update_roots,
        &args.repository.edit_git_index,
        &discard_roots,
        &conflict_roots,
        &args.repository.allow_git_commit,
    ];
    let agent_updates = agent_updates::Service::open(
        &args.share_agent_cli,
        &args.allow_agent_cli_update,
        store.profile_dir(),
        writable_roots,
        args.agent_update_policy,
    )?;
    let binary_files = shares::Shares::open(&store, &args.share_binary_files)?;
    let mut credentials = output_paths.to_vec();
    credentials.extend(pending_ssh.credentials().map(Some));
    credentials.extend(ssh_moves.credentials().map(Some));
    let credentials = credentials.as_slice();
    let managed = managed::Grant::open(*args.managed, writable_roots, credentials)?;
    let fetches = git_inspection::fetch::Grants::open(
        &store,
        &args.repository.allow_fetch_branch,
        &args.repository.allow_fetch_review,
        credentials,
    )?;
    let jira_summary = jira::summary::Grant::open(&args.reviews.allow_jira_summary)?;
    let drafts = git_inspection::drafts::Grants::open(
        &store,
        &args.repository.allow_git_draft,
        credentials,
    )?;
    let cleanup =
        git_inspection::cleanup::Grants::open(&store, &args.share_cleanup_worktree, credentials)?
            .approve_archives(&store, &args.allow_cleanup_archive)?;
    if !args.share_clone_parent.is_empty() {
        std::fs::create_dir_all(store.profile_dir())?;
    }
    let clone_parents =
        files::nested_projects::Grants::open(&store, &args.share_clone_parent, &[], credentials)?;
    let repo_clone = files::nested_projects::creation::Clones::open(
        &store,
        &args.allow_clone_repo,
        credentials,
    )?;
    let repo_create = files::nested_projects::creation::Creations::open(
        &store,
        &args.allow_create_repo,
        credentials,
    )?;
    let repo_add = files::nested_projects::registration::Destinations::open(
        &store,
        &args.allow_add_repo,
        credentials,
    )?;
    let folders = folders::Grants::open(
        &store,
        args.share_folder,
        args.edit_folder,
        args.allow_remove_folder,
        args.allow_create_folder,
        args.allow_relink_folder,
        credentials,
    )?;
    git.allow_submodules(&store, &args.repository.share_git_submodule, credentials)?;
    let formatters = files::format::Grants::open(
        &store,
        &args.format_files,
        [&edits, &uploads, &transfers, &creates],
        credentials,
    )?;
    let watches = files::watch::Grants::open(&store, &args.watch_files, credentials)?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let page_probes = ports::page::Pages::open(
        &store,
        &args.probe_port_page,
        &args.probe_port_cert,
        credentials,
    )
    .await?;
    let port_scans = ports::Grants::open(&store, &args.share_ports, credentials)?;
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let port_stops = ports::Stops::open(&store, &args.stop_worktree_port, credentials).await?;
    let diagnostics = shares::Shares::open(&store, &args.diagnose_workspace)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let remove_worktree = git_inspection::retire_worktree::Grant::open(
        &store,
        &args.projects.allow_remove_worktree,
        credentials,
    )?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let archive_worktree = git_inspection::archive_worktree::Grant::open(
        &store,
        &args.projects.allow_archive_worktree,
        ruca_workspace::lineage::archive::Action::Archive,
        credentials,
    )?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let restore_worktree = git_inspection::archive_worktree::Grant::open(
        &store,
        &args.projects.allow_restore_worktree,
        ruca_workspace::lineage::archive::Action::Restore,
        credentials,
    )?;
    let create_worktree = git_inspection::new_worktree::Grant::open(
        &store,
        &args.projects.allow_create_worktree,
        credentials,
    )?;
    let caller_parents = worktree_lineage::Grants::open_caller(
        &store,
        &args.projects.resolve_worktree_parent,
        credentials,
    )?;
    let worktree_annotations =
        worktree_edits::Grants::open(&store, &args.projects.edit_worktree_metadata, credentials)?;
    let worktree_order =
        worktree_edits::Grants::open(&store, &args.projects.allow_order_worktree, credentials)?;
    let worktree_lineage =
        worktree_lineage::Grants::open(&store, &args.projects.share_worktree_lineage, credentials)?;
    let retired_worktrees = repo_settings::Grants::open(
        &store,
        &args.projects.share_retired_worktree_names,
        credentials,
    )?;
    let detected_worktrees =
        repo_settings::Grants::open(&store, &args.projects.share_detected_worktrees, credentials)?;
    let removal_previews =
        nested_worktrees::Previews::open(&store, &args.projects.share_worktree_removal_preview)?;
    files::validate_edits(&diagnostics.0, &store, credentials)?;
    let mut hook_paths = args.projects.share_repo_hooks;
    hook_paths.extend_from_slice(&args.projects.share_repo_hook_sources);
    let repo_hooks = repo_settings::Grants::open(&store, &hook_paths, credentials)?;
    let hook_sources =
        repo_settings::Grants::open(&store, &args.projects.share_repo_hook_sources, credentials)?;
    anyhow::ensure!(
        hook_sources.only_git(),
        "Choose a registered primary Git checkout to share hook sources"
    );
    let hosted_reviews = hosted_stacks::Grants::open_with(
        &store,
        &args.reviews.create_hosted_reviews,
        credentials,
        hosted_stacks::Access::Create,
    )
    .await?;
    let hosted_branches = hosted_stacks::Grants::open_with(
        &store,
        &args.reviews.share_hosted_review_branches,
        credentials,
        hosted_stacks::Access::Branch,
    )
    .await?;
    let hosted_eligibility = hosted_stacks::Grants::open_with(
        &store,
        &args.reviews.share_hosted_review_eligibility,
        credentials,
        hosted_stacks::Access::Preview,
    )
    .await?;
    let hosted_stacks = hosted_stacks::Grants::open(
        &store,
        &args.reviews.create_hosted_review_stacks,
        credentials,
    )
    .await?;
    let github_merge_queue = repo_settings::github::CheckGrants::open(
        &store,
        &args.share_github_merge_queue,
        credentials,
    )?;
    let github_writes =
        repo_settings::github::Writes::open(&store, &args.reviews, credentials).await?;
    let github_items = repo_settings::github::CheckGrants::open(
        &store,
        &args.reviews.share_github_items,
        credentials,
    )?;
    let github_pr_files = repo_settings::github::CheckGrants::open(
        &store,
        &args.reviews.share_github_pr_files,
        credentials,
    )?;
    let github_quota = repo_settings::github::CheckGrants::open(
        &store,
        &args.reviews.share_github_quota,
        credentials,
    )?;
    let github_field_options = repo_settings::github::CheckGrants::open(
        &store,
        &args.share_github_field_options,
        credentials,
    )?;
    let forge = repo_settings::forge::Access::open(
        &store,
        &args.share_review_provider,
        &args.share_github_issue_source,
        credentials,
    )?;
    let github_project_discovery = repo_settings::github_discovery::Accounts::open(
        &store,
        &args.reviews.share_github_project_discovery,
        credentials,
    )
    .await?;
    let github_project_field_edits = repo_settings::github_views::Projects::for_edits(
        &store,
        &args.reviews.edit_github_project_fields,
        credentials,
    )
    .await?;
    let github_project_tables = repo_settings::github_views::Projects::open(
        &store,
        &args.reviews.share_github_project_table,
        credentials,
    )
    .await?;
    let github_project_views = repo_settings::github_views::Projects::open(
        &store,
        &args.reviews.share_github_project_views,
        credentials,
    )
    .await?;
    let github_type_edits = repo_settings::github::CheckGrants::for_type_edits(
        &store,
        &args.reviews.edit_github_issue_types,
        credentials,
    )
    .await?;
    let github_issue_types = repo_settings::github::CheckGrants::open(
        &store,
        &args.reviews.share_github_issue_types,
        credentials,
    )?;
    let gitlab_quota = args
        .gitlab
        .share_gitlab_rate_limit
        .as_deref()
        .map(|name| ruca_workspace::gitlab::quota::Grant::open(&store, name))
        .transpose()
        .context("Select the named GitLab profile account to share its quota")?;
    let gitlab_issue_list = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_issue_list,
        credentials,
        4,
    )
    .await?;
    let gitlab_mr_list = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_mr_list,
        credentials,
        4,
    )
    .await?;
    let gitlab_work_item_list = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_work_item_list,
        credentials,
        4,
    )
    .await?;
    let gitlab_issue_notes = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.comment_gitlab_issues,
        credentials,
        1,
    )
    .await?;
    let gitlab_inline_notes = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.comment_gitlab_mr_diffs,
        credentials,
        1,
    )
    .await?;
    let gitlab_mr_notes = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.comment_gitlab_mrs,
        credentials,
        1,
    )
    .await?;
    let gitlab_todos = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_todos,
        credentials,
        2,
    )
    .await?;
    let gitlab_traces = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_job_traces,
        credentials,
        2,
    )
    .await?;
    let gitlab_retries = repo_settings::gitlab_items::Retries::open(
        &store,
        &args.gitlab.retry_gitlab_job,
        credentials,
    )
    .await?;
    let gitlab_labels = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_labels,
        credentials,
        4,
    )
    .await?;
    let gitlab_assignable_users = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_assignable_users,
        credentials,
        4,
    )
    .await?;
    let gitlab_merges = repo_settings::gitlab_items::Projects::for_merges(
        &store,
        &args.gitlab.merge_gitlab_mrs,
        &args.gitlab.allow_gitlab_mr_fork,
        credentials,
    )
    .await?;
    let gitlab_mr_updates = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.update_gitlab_mrs,
        credentials,
        1,
    )
    .await?;
    let gitlab_issue_creation = repo_settings::gitlab_items::Projects::for_creation(
        &store,
        &args.gitlab.create_gitlab_issues,
        credentials,
    )
    .await?;
    let gitlab_issue_updates = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.update_gitlab_issues,
        credentials,
        1,
    )
    .await?;
    let gitlab_mr_state = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.update_gitlab_mr_state,
        credentials,
        1,
    )
    .await?;
    let gitlab_reviewers = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.update_gitlab_mr_reviewers,
        credentials,
        1,
    )
    .await?;
    let gitlab_discussions = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.resolve_gitlab_discussions,
        credentials,
        1,
    )
    .await?;
    let gitlab_item_details = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_work_item_details,
        credentials,
        4,
    )
    .await?;
    let gitlab_items = repo_settings::gitlab_items::Projects::open(
        &store,
        &args.gitlab.share_gitlab_work_items,
        credentials,
        4,
    )
    .await?;
    let github_login = repo_settings::github_login::Projects::open(
        &store,
        &args.reviews.edit_github_login,
        credentials,
    )?;
    let github_accounts = repo_settings::github_accounts::Accounts::open(
        &store,
        &args.reviews.share_github_accounts,
        credentials,
    )?;
    let github_checks = repo_settings::github::CheckGrants::open(
        &store,
        &args.reviews.share_github_checks,
        credentials,
    )?
    .with_cadence(args.github_check_refresh);
    let github_check_details = repo_settings::github::CheckGrants::open(
        &store,
        &args.reviews.share_github_check_details,
        credentials,
    )?;
    let repo_refs =
        repo_settings::Grants::open(&store, &args.projects.share_repo_refs, credentials)?;
    let project_groups = project_groups::Groups::open(
        &store,
        &args.projects.share_project_group,
        &args.projects.edit_project_group,
        &args.projects.manage_project_group_tree,
        &args.projects.move_group_project,
    )?;
    let nested_projects = files::nested_projects::Grants::open(
        &store,
        &args.projects.scan_project_root,
        &args.projects.import_project_root,
        credentials,
    )?;
    let repo_settings =
        repo_settings::Grants::open(&store, &args.projects.share_repo_settings, credentials)?;
    let base_edits = repo_settings::Grants::open(&store, &args.edit_repo_base, credentials)?;
    let sparse_edits = repo_settings::Grants::open(&store, &args.edit_sparse_presets, credentials)?;
    let issue_edits = repo_settings::Grants::open(&store, &args.edit_issue_command, credentials)?;
    let issue_commands =
        repo_settings::Grants::open(&store, &args.share_issue_command, credentials)?;
    let branch_creates = git_inspection::BranchWrites::open(
        &store,
        &args.repository.create_git_branches,
        credentials,
    )?;
    let branch_switches = git_inspection::BranchWrites::open(
        &store,
        &args.repository.switch_git_branches,
        credentials,
    )?;
    let branch_advances = git_inspection::BranchAdvances::open(
        &store,
        &advance_roots,
        &args.repository.allow_git_fast_forward,
        credentials,
    )?;
    let local_base_sync = git_inspection::local_base_sync::Grants::open(
        &store,
        &args.repository.allow_local_base_sync,
        credentials,
        &id,
    )?;
    let git_sequence = git_inspection::sequence::Grants::open(
        &store,
        &args.repository.recover_git_operation,
        credentials,
    )?;
    let commit_action = git_inspection::CommitAction::open(
        &store,
        &args.repository.allow_git_commit_action,
        credentials,
    )?;
    let commits = git_inspection::commit::Grants::open(
        &store,
        &args.repository.allow_git_commit,
        credentials,
    )?;
    let discard = git_inspection::discard::Grants::open(
        &store,
        &args.repository.allow_git_discard,
        credentials,
    )?;
    let conflicts = git_inspection::conflict::Grants::open(
        &store,
        &args.repository.resolve_git_conflict,
        credentials,
    )?;
    let index_shares = shares::Shares::open(&store, &args.repository.edit_git_index)?;
    let git_index_protected = files::validate_edits(&index_shares.0, &store, credentials)?;
    let git_index = git_inspection::Grants::from_shares(&store, index_shares)?;
    let edit_permissions = files::EditPermissions::open(&store, &edits, &creates, credentials)?;
    let upload_protected = files::validate_edits(&uploads.0, &store, credentials)?;
    let upload_registrations = files::upload::Registrations::open(&store, &uploads)?;
    let resumable_uploads = files::resume::Service::open(
        &store,
        shares::Shares::open(&store, &args.resumable_upload_files)?,
        shares::Shares::open(&store, &args.replace_upload_files)?,
        &creates,
        credentials,
    )?;
    let directory_copies = files::copy_directory::Grants::open(
        &store,
        &args.allow_copy_directory,
        credentials,
        files::copy_directory::Operation::Copy,
    )?;
    let directory_moves = files::copy_directory::Grants::open(
        &store,
        &args.allow_rename_directory,
        credentials,
        files::copy_directory::Operation::Rename,
    )?;
    let directory_deletions =
        files::delete_directory::Grants::open(&store, &args.allow_delete_directory, credentials)?;
    let exact_deletions =
        files::delete::Grants::open(&store, &args.allow_delete_file, credentials)?;
    let transfer_protected = files::validate_edits(&transfers.0, &store, credentials)?;
    let create_protected = files::validate_edits(&creates.0, &store, credentials)?;
    let binary_protected = files::validate_edits(&binary_files.0, &store, credentials)?;
    let search_grants = files::SearchGrants::open(&files, &edits, &store, credentials);
    let file_links = files::LinkReads::open(
        &store,
        &args.share_file_links,
        &files,
        &edits,
        &search_grants,
    )?;
    let worktree_memory = (!args.share_worktree_memory.is_empty())
        .then(|| memory::Worktrees::open(&store, &args.share_worktree_memory, credentials, false))
        .transpose()?;
    let linear_context =
        linear_context::Grants::open(&store, &args.share_linear_context, credentials)?;
    let quick = settings::quick::Grants::open(&store, &args.sessions, credentials)?;
    let usage = usage::Grants::open(&store, &args.sessions.share_workspace_usage, credentials)?;
    let worktree_ps = worktree_ps::Grants::open(&store, &args.share_worktree_ps, credentials)?;
    let browser_review =
        browser_review::Grants::open(&store, &args.allow_browser_review, credentials)?;
    let auto_name = auto_name::Grants::open(&store, args.auto_name, credentials)?;
    let host_paths = files::host_paths::Grants::open(&store, &args.share_host_paths, credentials)?;
    let mcp_servers = mcp_servers::Grants::open(&store, args.mcp_servers, credentials)?;
    let task_folders = git_inspection::task_folder::Grants::open(
        &store,
        &args.share_task_folder_status,
        &args.share_task_folder_diff,
        credentials,
    )?;
    let workspace_space =
        workspace_space::Grants::open(&store, &args.share_workspace_space, credentials)?;
    let activity_marks =
        worktree_ps::marks::Grants::open(&store, args.activity_marks, credentials)?;
    let terminals = shares::Shares::open(&store, &args.share_terminals)?;
    let terminal_controls = shares::Shares::open(&store, &args.control_terminals)?;
    let active_terminals =
        terminals::active::Grants::open(&store, [&terminals, &terminal_controls])?;
    let terminal_files = files::terminal_links::Grants::open(
        &store,
        &terminals,
        &active_terminals,
        &args.share_terminal_file,
        &args.sessions.edit_terminal_file,
        credentials,
    )?;
    let terminal_start = terminals::launch::Grant::open(
        &store,
        args.start_terminal,
        args.terminal_program,
        args.terminal_arg,
        args.restore_terminal_source,
        [&edits, &uploads, &creates, &transfers],
        credentials,
    )?;
    let terminal_stop_set =
        terminals::stop_set::Grant::open(&store, args.sessions.stop_terminal_set)?;
    let terminal_recovery =
        terminals::recovery::Grants::open(&store, &args.inspect_terminal_recovery, credentials)?;
    let terminal_panes = terminals::recovery::Panes::open(
        &store,
        &args.allow_terminal_recovery,
        credentials,
        [&terminals, &terminal_controls],
    )?;
    let workspace_sleep = terminals::sleep::Grant::open(
        &store,
        args.sessions.sleep_worktree,
        args.sessions.sleep_worktree_chat,
    )?;
    let terminal_stops = shares::Shares::open(&store, &args.stop_terminals)?;
    let server_allowance_edits = introductions::allowances::Edit::open(
        &store,
        &args.sessions.edit_server_allowance,
        &key.public_key,
    )?;
    if !args.sessions.require_server_introductions.is_empty()
        || !args.sessions.share_server_allowances.is_empty()
        || !args.sessions.share_server_asks.is_empty()
        || !args.sessions.decide_server_asks.is_empty()
    {
        ensure!(
            args.sessions.require_server_introductions.len()
                + args.sessions.share_server_allowances.len()
                + args.sessions.share_server_asks.len()
                + args.sessions.decide_server_asks.len()
                <= 128,
            "Select at most 128 bot grants for incoming server requests"
        );
        let chats = ruca_sessions::Store::at(store.profile_dir())?.chats()?;
        for id in args
            .sessions
            .require_server_introductions
            .iter()
            .chain(&args.sessions.share_server_allowances)
            .chain(&args.sessions.share_server_asks)
            .chain(&args.sessions.decide_server_asks)
        {
            chats
                .bot(*id)
                .context("Choose a registered local bot for incoming requests")?;
        }
    }
    if !args.sessions.receive_chat_attachments.is_empty()
        || !args.sessions.share_chat_attachments.is_empty()
        || !args.sessions.share_session_title.is_empty()
        || !args.sessions.share_session_history.is_empty()
        || !args.sessions.prepare_session_handoff.is_empty()
    {
        let chats = ruca_sessions::Store::at(store.profile_dir())?.chats()?;
        ensure!(
            args.sessions.share_session_title.len() <= 64,
            "Share at most 64 session titles"
        );
        for &id in &args.sessions.share_session_title {
            use ruca_sessions::chat::Provider;
            ensure!(
                matches!(chats.info(id)?.provider, Provider::Claude | Provider::Codex),
                "Choose a Claude or Codex chat for title sharing"
            );
        }
        ensure!(
            args.sessions.share_session_history.len() <= 64,
            "Share at most 64 history rows"
        );
        ensure!(
            args.sessions.prepare_session_handoff.len() <= 64,
            "Select at most 64 chats for history handoff"
        );
        for &id in args
            .sessions
            .share_chat_attachments
            .iter()
            .chain(&args.sessions.share_session_history)
            .chain(&args.sessions.prepare_session_handoff)
        {
            chats.info(id)?;
        }
        for &id in &args.sessions.receive_chat_attachments {
            anyhow::ensure!(
                chats.info(id)?.imported.is_none(),
                "Select a writable local chat"
            );
        }
    }
    let session_archive = session_archive::Access::open(
        &store,
        &args.sessions.prepare_session_resume,
        &args.sessions.delete_imported_session,
        credentials,
    )?;
    let linear_views = linear_views::Grants::open(&store, &args.linear).await?;
    let preflight = preflight::Checks::open(
        args.check_github_auth.as_deref(),
        args.check_gitlab_auth.as_deref(),
        [&edits, &uploads, &creates, &transfers],
    )?
    .with_models(&store, &diagnostics, args.share_host_diagnostics)?;
    let schedules = schedules::Grants::open(
        &store,
        args.schedules,
        credentials,
        [&edits, &uploads, &creates, &transfers],
    )?;
    let skills = skills::Grants::open(&store, args.skills, credentials)?;
    let catalog_edits = catalog_edits::Grants::open(&store, args.catalog_edits, credentials)?;
    let bot_admin = bot_admin::Grants::open(&store, args.bot_admin, credentials)?;
    let agent_chats = agent_chat::Grants::open(
        &store,
        args.agent_chats,
        &args.sessions.receive_chat_attachments,
        credentials,
        [&edits, &uploads, &creates, &transfers],
    )?;
    let runs = orchestration::Grants::open(
        &store,
        args.runs,
        credentials,
        [&edits, &uploads, &creates, &transfers],
    )?;
    let run_mail = run_mail::Grants::open(&store, args.run_mail, credentials)?;
    let bots = bots::Grants::open(
        &store,
        args.bots,
        credentials,
        [&edits, &uploads, &creates, &transfers],
    )?;
    let ssh_additions = pending_ssh.activate(&store)?;
    let directory_pages = files::pages::Cache::new(!files.is_empty() || !edits.is_empty());
    let plugins = plugins::Grants::open(&store, args.plugins)?;
    let webhooks = user_webhooks::Grants::open(
        store.profile_dir(),
        &args.sessions.share_webhook,
        &args.sessions.allow_pause_webhook,
        &args.sessions.inspect_webhook_bodies,
        &args.sessions.allow_sample_webhook,
        &args.sessions.allow_delete_webhook,
    )?;
    let clipboard = args
        .sessions
        .receive_clipboard_images
        .then(|| clipboard::Images::open(store.profile_dir()))
        .transpose()?;
    let chat_history_usage =
        chat_history_usage::Grant::open(store.profile_dir(), args.share_chat_history_usage)?;
    let old_chats =
        chat_history_usage::OldChats::open(store.profile_dir(), args.share_old_chat_inventory)?;
    let host = Arc::new(Host {
        restart_impact: restart_impact::Activity::new(args.share_restart_impact),
        task_folders,
        clipboard,
        preflight,
        schedules,
        skills,
        catalog_edits,
        agent_chats,
        runs,
        run_mail,
        bots,
        bot_admin,
        plugins,
        google,
        bot_tools,
        managed,
        webhooks,
        linear_views,
        linear_context,
        record_desktop_accounts: args.record_desktop_accounts,
        peer_desktops: peer_desktops::Registry::open(
            args.share_peer_desktops,
            &args.peer_desktop_label,
        )?,
        history: args
            .share_codex_history_usage
            .as_deref()
            .map(history::Service::open)
            .transpose()?,
        browse_root: args
            .share_browse_root
            .as_deref()
            .map(files::browse::Grant::open)
            .transpose()?,
        jira,
        folders,
        repo_settings,
        project_groups,
        clone_parents,
        repo_clone,
        repo_create,
        repo_add,
        nested_projects,
        repo_hooks,
        hook_sources,
        repo_refs,
        github_check_details,
        github_merge_queue,
        hosted_stacks,
        hosted_reviews,
        hosted_eligibility,
        hosted_branches,
        hosted_branch_ttl: args.reviews.hosted_review_branch_cache_seconds,
        github_issue_types,
        github_type_edits,
        github_project_views,
        github_project_tables,
        github_project_field_edits,
        github_project_discovery,
        forge,
        gitlab_items,
        gitlab_quota,
        gitlab_item_details,
        gitlab_discussions,
        gitlab_merges,
        gitlab_mr_updates,
        gitlab_issue_creation,
        gitlab_issue_updates,
        gitlab_mr_state,
        gitlab_reviewers,
        gitlab_issue_list,
        gitlab_mr_list,
        gitlab_work_item_list,
        gitlab_issue_notes,
        gitlab_mr_notes,
        gitlab_inline_notes,
        gitlab_todos,
        gitlab_traces,
        gitlab_retries,
        gitlab_labels,
        gitlab_assignable_users,
        github_writes,
        github_items,
        github_pr_files,
        github_quota,
        github_field_options,
        github_checks,
        github_accounts,
        github_login,
        issue_commands,
        issue_edits,
        require_server_introductions: args.sessions.require_server_introductions,
        share_server_allowances: args.sessions.share_server_allowances,
        server_allowance_edits,
        share_server_asks: args.sessions.share_server_asks,
        decide_server_asks: args.sessions.decide_server_asks,
        receive_chat_attachments: args.sessions.receive_chat_attachments,
        share_session_search: args.sessions.share_session_search,
        manage_session_search: args.sessions.manage_session_search,
        share_session_titles: args.sessions.share_session_title,
        share_session_history: args.sessions.share_session_history,
        prepare_session_handoff: args.sessions.prepare_session_handoff,
        session_archive,
        share_chat_attachments: args.sessions.share_chat_attachments,
        sparse_edits,
        base_edits,
        key,
        token: service_token.unwrap_or_else(random_token),
        id,
        store,
        files,
        binary_files,
        binary_protected,
        artifacts,
        phone_artifacts,
        artifact_publishers,
        search_grants,
        file_links,
        watches,
        formatters,
        directory_pages,
        fetches,
        drafts,
        jira_summary,
        git,
        git_links,
        git_index,
        conflicts,
        discard,
        commits,
        branch_creates,
        branch_switches,
        branch_advances,
        commit_action,
        git_sequence,
        local_base_sync,
        git_index_protected,
        edits,
        edit_permissions,
        creates,
        uploads,
        upload_protected,
        upload_registrations,
        resumable_uploads,
        upload_slots: Arc::new(Semaphore::new(UPLOAD_SLOTS)),
        transfers,
        directory_copies,
        directory_moves,
        directory_deletions,
        exact_deletions,
        transfer_protected,
        create_protected,
        terminals,
        active_terminals,
        terminal_files,
        worktree_ps,
        browser_review,
        workspace_space,
        chat_history_usage,
        old_chats,
        auto_name,
        host_paths,
        mcp_servers,
        activity_marks,
        usage,
        quick,
        agent_settings: settings::AgentAccess::new(
            args.share_host_diagnostics || args.sessions.share_agent_preferences,
            args.sessions.edit_agent_preferences,
        ),
        terminal_limit: (args.share_terminal_limit || args.edit_terminal_limit)
            .then(|| terminals::policy::Grant::new(args.edit_terminal_limit)),
        terminal_controls,
        terminal_stops,
        terminal_stop_set,
        terminal_recovery,
        terminal_panes,
        workspace_sleep,
        terminal_start,
        cleanup,
        share_activity: args.share_activity,
        share_automatic_work: args.share_automatic_work || args.allow_resume_automatic_work,
        allow_resume_automatic_work: args.allow_resume_automatic_work,
        share_host_targets: args.share_host_targets,
        ssh_targets,
        ssh_additions,
        ssh_moves,
        share_host_diagnostics: args.share_host_diagnostics,
        share_activity_stats: args.share_activity_stats,
        agent_updates,
        #[cfg(unix)]
        agent_teams,
        agent_path: agent_path::Inventory::open(args.agent_login_shell.as_deref())?,
        memory: (args.share_runtime_memory || worktree_memory.is_some())
            .then(memory::Memory::new)
            .transpose()?,
        worktree_memory,
        diagnostics,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        page_probes,
        port_scans,
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        port_stops,
        removal_previews,
        detected_worktrees,
        retired_worktrees,
        worktree_lineage,
        worktree_order,
        worktree_annotations,
        caller_parents,
        create_worktree,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        remove_worktree,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        archive_worktree,
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        restore_worktree,
        share_references: args.share_references,
        share_reference_origins: args.share_reference_origins,
        persistent_identity: args.identity_file.is_some(),
        devices: Mutex::new(devices),
    });
    if host.resumable_uploads.enabled() || host.clipboard.is_some() {
        let weak = Arc::downgrade(&host);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let Some(host) = weak.upgrade() else { break };
                if let Some(images) = &host.clipboard {
                    images.expire();
                }
                if host.resumable_uploads.enabled() {
                    host.resumable_uploads.expire();
                }
            }
        });
    }
    if args.ssh_foreground_owner_key.is_some() {
        let mut channel = std::io::stdout().lock();
        writeln!(
            channel,
            "RUCA-SSH-HOST/1 {}",
            host.encoded_offer(addr, None, None)
        )?;
        channel.flush()?;
    }
    if let Some(path) = args.pairing_file {
        host.write_offer(addr, &path, None, None)?;
        eprintln!("Runtime access link saved to {}.", path.display());
    }
    let relay = match (args.relay_director, args.relay_token_file) {
        (Some(d), Some(t)) => Some(relay::start(host.clone(), d, t, args.relay_region).await?),
        _ => None,
    };
    if let Some(path) = args.mobile_pairing_file {
        let (id, token) = host.devices.lock().unwrap().issue()?;
        let publish=async{
            let relay_offer=if let Some(control)=&relay {
                let invite=control.request(json!({"type":"invite-create","reqId":uuid::Uuid::new_v4().to_string(),"relayDeviceId":id})).await?;
                let mut endpoint=control.endpoint.clone();
                endpoint["inviteToken"]=invite["inviteToken"].clone();endpoint["inviteExpiresAt"]=invite["expiresAt"].clone();Some(endpoint)
            }else{None};
            host.write_offer(addr,&path,Some((&id,&token)),relay_offer)
        }.await;
        if let Err(err) = publish {
            host.devices.lock().unwrap().revoke(&id)?;
            return Err(err);
        }
        eprintln!("Mobile invite saved to {}.", path.display());
    }
    #[cfg(target_os = "linux")]
    if notify_manager {
        user_service::ready()?;
    }
    eprintln!("Listening on {addr}.");
    let capacity = Arc::new(Semaphore::new(32));
    loop {
        let permit = capacity.clone().acquire_owned().await?;
        let (socket, _) = listener.accept().await?;
        let host = host.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = serve(socket, host).await;
        });
    }
}
