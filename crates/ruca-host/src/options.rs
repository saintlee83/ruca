//! Keep groups small. In unoptimized builds Clap constructs each group's
//! arguments in one stack frame, including the values for every builder.
use std::path::PathBuf;

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct WorktreeOptions {
    /// Let runtime pairings scan active and archived local checkouts of this registered primary project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_detected_worktrees: Vec<PathBuf>,
    /// Share generated managed worktree names already reserved in this project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_retired_worktree_names: Vec<PathBuf>,
    /// Share verified parent-child links only when both active Git checkouts are selected.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) share_worktree_lineage: Vec<PathBuf>,
    /// Let a paired desktop order this particular active local Git checkout.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) allow_order_worktree: Vec<PathBuf>,
    /// Let a desktop edit the selected Git checkout's label, note, pinned and unread flags.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) edit_worktree_metadata: Vec<PathBuf>,
    /// Publish this active Git checkout as a possible parent for paired runtime callers.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) resolve_worktree_parent: Vec<PathBuf>,
    /// Permit a runtime pairing to create this one named local branch and managed checkout at the exact commit.
    #[arg(long, num_args=3,value_names=["PRIMARY_GIT_PROJECT","NAME","FULL_BASE_COMMIT"])]
    pub(super) allow_create_worktree: Vec<String>,
    /// Allow physical archive of this exact clean attached checkout at its reviewed commit.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[arg(long,num_args=4,value_names=["PROJECT","MANAGED_WORKTREE","ARCHIVE_HEAD","ORIGINAL_INSTANCE_UUID"])]
    pub(super) allow_archive_worktree: Vec<String>,
    /// Allow the original archived checkout to return at this exact retained branch commit.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[arg(long,num_args=4,value_names=["PROJECT","MANAGED_WORKTREE","RESTORE_HEAD","ORIGINAL_INSTANCE_UUID"])]
    pub(super) allow_restore_worktree: Vec<String>,
    /// Permit clean detachment of this exact managed Git checkout while retaining its branch and files for recovery.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[arg(long,num_args=3,value_names=["MANAGED_WORKTREE","FULL_HEAD","INSTANCE_UUID"])]
    pub(super) allow_remove_worktree: Vec<String>,
    /// Permit listing the physically nested Git checkouts under this linked worktree.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) share_worktree_removal_preview: Vec<PathBuf>,
    /// Permit runtime credentials to inspect setup suggestions, default Git base and sparse presets for this registered primary project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_repo_settings: Vec<PathBuf>,
    /// Share the selected group metadata and its folder hook preview with paired desktops.
    #[arg(long, value_name = "GROUP_ID")]
    pub(super) share_project_group: Vec<String>,
    /// Allow paired desktops to edit the selected group display and hook policy.
    #[arg(long, value_name = "GROUP_ID")]
    pub(super) edit_project_group: Vec<String>,
    /// Allow paired desktops to manage this project group's subtree and register child groups.
    #[arg(long, value_name = "GROUP_ID")]
    pub(super) manage_project_group_tree: Vec<String>,
    /// Allow paired desktops to move this registered project between editable groups and the root.
    #[arg(long, value_name = "PROJECT")]
    pub(super) move_group_project: Vec<PathBuf>,
    /// Share nested checkout names below this exact directory.
    #[arg(long, value_name = "DIRECTORY")]
    pub(super) scan_project_root: Vec<PathBuf>,
    /// Allow paired runtime clients to scan and register selected checkouts below this directory.
    #[arg(long, value_name = "DIRECTORY")]
    pub(super) import_project_root: Vec<PathBuf>,
    /// Allow runtime credentials to inspect only the shared setup/archive configuration in this primary checkout.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_repo_hooks: Vec<PathBuf>,
    /// Allow runtime clients to inspect setup/archive hooks at local commits in this registered Git project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_repo_hook_sources: Vec<PathBuf>,
    /// Allow runtime clients to search this registered project’s local and remote-tracking branch names.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_repo_refs: Vec<PathBuf>,
}

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct ReviewOptions {
    /// Draft issue titles from supplied text with one host-selected loopback Ollama model.
    #[arg(long,num_args=3,value_names=["SITE","PORT","MODEL"])]
    pub(super) allow_jira_summary: Vec<String>,
    /// Allow PNG and JPEG uploads to this GitHub.com repository using a named account.
    #[arg(long, value_name = "PROJECT")]
    pub(super) upload_github_images: Vec<PathBuf>,
    /// Permit creating issues with a named account selected on this project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) create_github_issues: Vec<PathBuf>,
    /// Permit editing the title, body and open state of this exact issue.
    #[arg(long,num_args=2,value_names=["PROJECT","NUMBER"],action=clap::ArgAction::Append)]
    pub(super) edit_github_issue: Vec<String>,
    /// Permit posting comments to this exact issue.
    #[arg(long,num_args=2,value_names=["PROJECT","NUMBER"],action=clap::ArgAction::Append)]
    pub(super) comment_github_issue: Vec<String>,
    /// Permit editing one issue comment owned by the selected GitHub account.
    #[arg(long,num_args=3,value_names=["PROJECT","ISSUE","COMMENT_ID"],action=clap::ArgAction::Append)]
    pub(super) edit_github_comment: Vec<String>,
    /// Permit deleting this exact issue comment owned by the selected GitHub account.
    #[arg(long,num_args=3,value_names=["PROJECT","ISSUE","COMMENT_ID"],action=clap::ArgAction::Append)]
    pub(super) delete_github_comment: Vec<String>,
    /// Permit editing title, body and open state of this exact pull request.
    #[arg(long,num_args=2,value_names=["PROJECT","NUMBER"],action=clap::ArgAction::Append)]
    pub(super) edit_github_pr: Vec<String>,
    /// Permit review notes and replies on this exact PR revision.
    #[arg(long,num_args=3,value_names=["PROJECT","NUMBER","HEAD"],action=clap::ArgAction::Append)]
    pub(super) review_github_pr: Vec<String>,
    /// Permit changing draft status, reviewers, review threads, reactions and viewed files at this head.
    #[arg(long,num_args=3,value_names=["PROJECT","NUMBER","HEAD"],action=clap::ArgAction::Append)]
    pub(super) manage_github_pr: Vec<String>,
    /// Permit changing automatic merge settings at this PR head.
    #[arg(long,num_args=3,value_names=["PROJECT","NUMBER","HEAD"],action=clap::ArgAction::Append)]
    pub(super) auto_merge_github_pr: Vec<String>,
    /// Permit requesting reruns for the selected PR and head.
    #[arg(long,num_args=3,value_names=["PROJECT","NUMBER","HEAD"],action=clap::ArgAction::Append)]
    pub(super) rerun_github_checks: Vec<String>,
    /// Permit a merge commit on this exact PR revision.
    #[arg(long,num_args=3,value_names=["PROJECT","NUMBER","HEAD"],action=clap::ArgAction::Append)]
    pub(super) merge_github_pr: Vec<String>,
    /// Share issue and PR cards, bodies and comments from this registered GitHub origin.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_github_items: Vec<PathBuf>,
    /// Share changed file contents from PRs on this origin, including PR fork revisions.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_github_pr_files: Vec<PathBuf>,
    /// Share REST, search and GraphQL quota counters for this project's account.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_github_quota: Vec<PathBuf>,
    /// Permit desktop runtime credentials to read GitHub check details and job log excerpts for this project's selected origin and account.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_github_check_details: Vec<PathBuf>,
    /// Share GitHub CLI account metadata for this registered project's origin host.
    #[arg(long,num_args=3,value_names=["PROJECT","HOST","GH_EXECUTABLE"])]
    pub(super) share_github_accounts: Vec<String>,
    /// Allow runtime peers to choose a preconfigured GitHub CLI account for this primary project (repeat per profile).
    #[arg(long,num_args=2,value_names=["PROJECT","ACCOUNT_PROFILE"])]
    pub(super) edit_github_login: Vec<String>,
    /// Permit desktop runtime credentials to list checks, commit statuses and approval blockers for this GitHub project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_github_checks: Vec<PathBuf>,
    /// Permit desktop clients to add a published child PR to an existing GitHub.com parent for this exact registered checkout and selected account.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) create_hosted_review_stacks: Vec<PathBuf>,
    /// Permit a desktop runtime to create a pull or merge request for this registered checkout.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) create_hosted_reviews: Vec<PathBuf>,
    /// Share review creation eligibility for this checkout with desktop runtime clients.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) share_hosted_review_eligibility: Vec<PathBuf>,
    /// Share hosted branch review details for branches in this primary Git project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_hosted_review_branches: Vec<PathBuf>,
    /// Maximum age of a reused branch review (0 always rechecks, 60s found, up to 900s absent).
    #[arg(long, default_value_t=0, value_parser=clap::value_parser!(u64).range(0..=900))]
    pub(super) hosted_review_branch_cache_seconds: u64,
    /// Share the selected named account's visible personal and organization GitHub project titles and links.
    #[arg(long, value_name = "CHECKOUT")]
    pub(super) share_github_project_discovery: Vec<PathBuf>,
    /// Allow desktop peers to change item fields in one named GitHub Project.
    #[arg(long,num_args=4,value_names=["CHECKOUT","OWNER_TYPE","OWNER","PROJECT_NUMBER"])]
    pub(super) edit_github_project_fields: Vec<PathBuf>,
    /// Read item rows and configuration from one named GitHub Project, including content across repositories.
    #[arg(long, num_args=4, value_names=["CHECKOUT","OWNER_TYPE","OWNER","PROJECT_NUMBER"])]
    pub(super) share_github_project_table: Vec<PathBuf>,
    /// Share the identity and view summaries of one GitHub Project v2 through this checkout and account.
    #[arg(long, num_args=4, value_names=["CHECKOUT","OWNER_TYPE","OWNER","PROJECT_NUMBER"])]
    pub(super) share_github_project_views: Vec<PathBuf>,
    /// Allow runtime clients to list issue types for this registered repository and GitHub account.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_github_issue_types: Vec<PathBuf>,
    /// Allow desktop peers to assign and clear issue types in this registered GitHub project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) edit_github_issue_types: Vec<PathBuf>,
}

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct GitlabOptions {
    /// Share only the account-wide REST quota of this selected GitLab profile account.
    #[arg(long, value_name = "ACCOUNT")]
    pub(super) share_gitlab_rate_limit: Option<String>,
    /// Read issue and MR cards for one selected GitLab project and account.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_work_items: Vec<PathBuf>,
    /// Read item bodies, discussions, MR diffs, reviews and same-project CI for this GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_work_item_details: Vec<PathBuf>,
    /// Allow runtime clients to resolve and reopen merge request discussions on this GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) resolve_gitlab_discussions: Vec<PathBuf>,
    /// Allow desktop peers to merge reviewed source revisions within this registered GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) merge_gitlab_mrs: Vec<PathBuf>,
    /// Allow one registered source fork in a previously approved GitLab merge target. Repeat per pair.
    #[arg(long, num_args = 2, value_names = ["TARGET", "SOURCE"])]
    pub(super) allow_gitlab_mr_fork: Vec<PathBuf>,
    /// Allow desktop peers to edit merge request metadata and mark drafts ready in this project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) update_gitlab_mrs: Vec<PathBuf>,
    /// Allow desktop peers to create issues as the selected GitLab user in this registered project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) create_gitlab_issues: Vec<PathBuf>,
    /// Allow desktop peers to edit issue fields and apply label changes in this registered GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) update_gitlab_issues: Vec<PathBuf>,
    /// Allow desktop peers to close or reopen merge requests in this registered project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) update_gitlab_mr_state: Vec<PathBuf>,
    /// Allow desktop peers to replace or clear the reviewers of merge requests in this project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) update_gitlab_mr_reviewers: Vec<PathBuf>,
    /// Share the issue list for this registered GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_issue_list: Vec<PathBuf>,
    /// Share the merge request list for this registered GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_mr_list: Vec<PathBuf>,
    /// Share the combined work item list for this registered GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_work_item_list: Vec<PathBuf>,
    /// Allow desktop peers to post text comments on GitLab issues in this project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) comment_gitlab_issues: Vec<PathBuf>,
    /// Allow desktop peers to post text comments on GitLab merge requests in this project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) comment_gitlab_mrs: Vec<PathBuf>,
    /// Permit desktop peers to create discussions on verified added lines of this project's MRs.
    #[arg(long, value_name = "PROJECT")]
    pub(super) comment_gitlab_mr_diffs: Vec<PathBuf>,
    /// Share issue and MR to-dos for the selected GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_todos: Vec<PathBuf>,
    /// Share CI log text for jobs in this GitLab project. Logs may contain sensitive data.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_job_traces: Vec<PathBuf>,
    /// Allow one retry of this exact failed or canceled GitLab job.
    #[arg(long,num_args=3,value_names=["PROJECT","JOB_ID","PIPELINE_ID"],action=clap::ArgAction::Append)]
    pub(super) retry_gitlab_job: Vec<String>,
    /// Share the label names of a selected GitLab project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_labels: Vec<PathBuf>,
    /// Share a selected GitLab project's assignable users, including inherited members.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_gitlab_assignable_users: Vec<PathBuf>,
}

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct SessionOptions {
    /// Share the profile's global command and prompt templates.
    #[arg(long)]
    pub(super) share_quick_commands: bool,
    /// Also allow saving and deleting reviewed global templates. No execution.
    #[arg(long)]
    pub(super) edit_quick_commands: bool,
    /// Share command and prompt templates on one registered project.
    #[arg(long, value_name = "PROJECT")]
    pub(super) share_project_commands: Vec<PathBuf>,
    /// Permit editing the selected project's templates. No execution.
    #[arg(long, value_name = "PROJECT")]
    pub(super) edit_project_commands: Vec<PathBuf>,
    /// Share only the default agent and disabled choices.
    #[arg(long)]
    pub(super) share_agent_preferences: bool,
    /// Permit changing those picker choices after reviewing their revision.
    #[arg(long)]
    pub(super) edit_agent_preferences: bool,
    /// Share aggregate provider-reported counts for completed native turns in this worktree.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) share_workspace_usage: Vec<PathBuf>,
    /// Approve stopping one fixed group of live interactive PTYs, captured at startup.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) stop_terminal_set: Option<PathBuf>,
    /// Permit a preview and one confirmed sleep of this workspace's reviewed terminals.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) sleep_worktree: Option<PathBuf>,
    /// Include this specific idle native chat if the client requests chat sleep.
    #[arg(long, value_name = "CHAT_UUID", requires = "sleep_worktree")]
    pub(super) sleep_worktree_chat: Vec<uuid::Uuid>,
    /// Permit one guarded text replacement of an exact file printed by a shared live PTY.
    #[arg(long,num_args=3,value_names=["WORKTREE","PTY","FILE"],action=clap::ArgAction::Append)]
    pub(super) edit_terminal_file: Vec<PathBuf>,
    /// Require a chat introduction or a previous server approval for new requests addressed to this local bot.
    #[arg(long, value_name = "BOT_ID")]
    pub(super) require_server_introductions: Vec<uuid::Uuid>,
    /// Share the list of allowed peer servers for this local bot.
    #[arg(long, value_name = "BOT_ID")]
    pub(super) share_server_allowances: Vec<uuid::Uuid>,
    /// Let a paired runtime preapprove or revoke this one peer for this one bot.
    #[arg(long, num_args = 2, value_names = ["BOT_ID", "ENVIRONMENT"], action=clap::ArgAction::Append)]
    pub(super) edit_server_allowance: Vec<String>,
    /// Share incoming requests waiting for a decision for this local bot.
    #[arg(long, value_name = "BOT_ID")]
    pub(super) share_server_asks: Vec<uuid::Uuid>,
    /// Let runtime clients decide pending requests for this bot, including future approval of the sending host.
    #[arg(long, value_name = "BOT_ID")]
    pub(super) decide_server_asks: Vec<uuid::Uuid>,
    /// Accept validated PNG/JPEG uploads into private temporary files on this runtime.
    #[arg(long)]
    pub(super) receive_clipboard_images: bool,
    /// Receive runtime attachment uploads into this local chat without starting a turn.
    #[arg(long, value_name = "CHAT_ID")]
    pub(super) receive_chat_attachments: Vec<uuid::Uuid>,
    /// Share full-text search across saved conversations and aggregate index status with paired runtimes.
    #[arg(long)]
    pub(super) share_session_search: bool,
    /// Allow paired runtimes to enable or disable indexing of the profile's stored history.
    #[arg(long)]
    pub(super) manage_session_search: bool,
    /// Let paired runtimes prepare a full local handoff snapshot and prompts for this saved chat.
    #[arg(long, value_name = "CHAT_ID")]
    pub(super) prepare_session_handoff: Vec<uuid::Uuid>,
    /// Share the fixed CLI resume arguments and workspace of this exact idle native thread.
    #[arg(long, value_name = "CHAT_ID")]
    pub(super) prepare_session_resume: Vec<uuid::Uuid>,
    /// Permit removal of this one reviewed, read-only import while preserving the source file.
    #[arg(long,num_args=2,value_names=["CHAT_ID","VERSION"],action=clap::ArgAction::Append)]
    pub(super) delete_imported_session: Vec<String>,
    /// Share this saved chat's history row, including its workspace, title and recent messages.
    #[arg(long, value_name = "CHAT_ID")]
    pub(super) share_session_history: Vec<uuid::Uuid>,
    /// Share the title of one recorded Claude or Codex chat with paired runtime clients.
    #[arg(long, value_name = "CHAT_ID")]
    pub(super) share_session_title: Vec<uuid::Uuid>,
    /// Share the card and recent call states of this exact registered local webhook.
    #[arg(long, value_name = "HOOK_ID")]
    pub(super) share_webhook: Vec<String>,
    /// Permit reading retained call envelopes and previewing filters on this exact retention generation.
    #[arg(long, value_name = "HOOK_ID")]
    pub(super) inspect_webhook_bodies: Vec<String>,
    /// Allow runtime clients to pause and resume this exact webhook’s existing saved automation.
    #[arg(long, value_name = "HOOK_ID")]
    pub(super) allow_pause_webhook: Vec<String>,
    /// Allow one real saved-task sample per operation ID on this exact live local hook.
    #[arg(long, value_name = "HOOK_ID")]
    pub(super) allow_sample_webhook: Vec<String>,
    /// Allow a paired runtime to remove this exact local webhook and its event trigger.
    #[arg(long, value_name = "HOOK_ID")]
    pub(super) allow_delete_webhook: Vec<String>,
    /// Share committed attachment previews and byte ranges in this exact chat.
    #[arg(long, value_name = "CHAT_ID")]
    pub(super) share_chat_attachments: Vec<uuid::Uuid>,
}

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct GitOptions {
    /// Fetch one branch from the exact configured origin, fast-forwarding its tracking ref only.
    #[arg(long,num_args=3,value_names=["PROJECT","ORIGIN","BRANCH"],action=clap::ArgAction::Append)]
    pub(super) allow_fetch_branch: Vec<String>,
    /// Fetch one GitHub PR or GitLab MR head into an isolated review ref.
    #[arg(long,num_args=4,value_names=["PROJECT","ORIGIN","KIND","NUMBER"],action=clap::ArgAction::Append)]
    pub(super) allow_fetch_review: Vec<String>,
    /// Let clients send staged and branch diffs from this worktree to one local Ollama model.
    #[arg(long,num_args=3,value_names=["WORKTREE","PORT","MODEL"],action=clap::ArgAction::Append)]
    pub(super) allow_git_draft: Vec<String>,
    /// Share worktree status and this entire repository's Git history with runtime clients.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) share_git: Vec<PathBuf>,
    /// Expose public forge commit and file links for this registered Git worktree to paired desktops.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) share_git_links: Vec<PathBuf>,
    /// Allow status inspection of this exact initialized submodule under a --share-git parent.
    #[arg(long)]
    pub(super) share_git_submodule: Vec<PathBuf>,
    /// Allow authenticated desktops to create new local branches in this worktree's shared repository.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) create_git_branches: Vec<PathBuf>,
    /// Approve one cherry-pick or revert on the named branch at its reviewed full HEAD.
    #[arg(long,num_args=5,value_names=["WORKTREE","BRANCH","HEAD","ACTION","COMMIT_ID"])]
    pub(super) allow_git_commit_action: Vec<String>,
    /// Complete, continue or abort only the reviewed merge, cherry-pick, revert or rebase.
    #[arg(long,num_args=5,value_names=["WORKTREE","BRANCH","HEAD","ACTION","SOURCE_OID"],action=clap::ArgAction::Append)]
    pub(super) recover_git_operation: Vec<String>,
    /// Approve one local base ref update with a backup and one matching undo.
    #[arg(long,num_args=6,value_names=["WORKTREE","BRANCH","LOCAL_OID","REMOTE_OID","REF","OPERATION_ID"],requires="identity_file")]
    pub(super) allow_local_base_sync: Vec<String>,
    /// Advance this checked-out branch from a specific full commit ID to a matching origin tip.
    #[arg(long,num_args=4,value_names=["WORKTREE","BRANCH","FROM_OID","TO_OID"],action=clap::ArgAction::Append)]
    pub(super) allow_git_fast_forward: Vec<String>,
    /// Permit switching to an existing local branch in this registered worktree.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) switch_git_branches: Vec<PathBuf>,
    /// Allow a runtime credential to stage or unstage named files in this registered Git worktree.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) edit_git_index: Vec<PathBuf>,
    /// Discard this working file version once. Choose tracked or untracked and retain the original.
    #[arg(long,num_args=3,value_names=["WORKTREE","FILE","KIND"],action=clap::ArgAction::Append)]
    pub(super) allow_git_discard: Vec<String>,
    /// Approve one current conflict version and resolution for a runtime client.
    #[arg(long, num_args=3, value_names=["WORKTREE","FILE","RESOLUTION"], action=clap::ArgAction::Append)]
    pub(super) resolve_git_conflict: Vec<String>,
    /// Approve one commit of this worktree's current staged tree, branch and parent.
    #[arg(long, value_name = "WORKTREE")]
    pub(super) allow_git_commit: Vec<PathBuf>,
}
