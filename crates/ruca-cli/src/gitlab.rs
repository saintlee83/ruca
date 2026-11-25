use crate::{body::Body, resolve_workspace};
use clap::{Args, Subcommand, ValueEnum};
use ruca_workspace::{
    ProjectKind, Store,
    gitlab::{Edit, GitLab, Page, Position, Resource},
};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Gitlab {
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    /// Require the HTTPS host (optionally host:port) bound to this worktree's selected account.
    #[arg(long,global=true,value_parser=host_name)]
    host: Option<String>,
    /// Select a project on that same instance by namespace/path, numeric ID or HTTPS project URL.
    #[arg(long, global = true)]
    project_ref: Option<String>,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Show the ten most recently opened GitLab project cards in this owner profile.
    RecentProjects,
    /// Combined GitLab issue and merge request queries for this project.
    #[command(subcommand)]
    WorkItem(WorkItem),
    /// Test the selected token and report the GitLab.com username.
    #[command(alias = "diagnose-auth")]
    TestConnection,
    #[command(subcommand)]
    Issue(Issue),
    /// List labels available in the selected project.
    Labels {
        #[command(flatten)]
        page: Paging,
        /// Return label names across all pages.
        #[arg(long,conflicts_with_all=["page","limit"])]
        names: bool,
        /// Return valid label names from the pinned project for the remote-compatible picker.
        #[arg(long,conflicts_with_all=["page","limit","names"])]
        picker: bool,
    },
    /// List project users eligible for selection by username.
    AssignableUsers {
        #[command(flatten)]
        page: Paging,
        /// Return project users across all pages in a single array.
        #[arg(long,conflicts_with_all=["page","limit"])]
        all: bool,
        /// Return the complete assignable picker, including members inherited from groups.
        #[arg(long,conflicts_with_all=["page","limit","all"])]
        inherited: bool,
    },
    /// List project members, including inherited group members.
    Members(Paging),
    /// List this account's pending To-Do items across projects.
    Todos {
        #[arg(long)]
        done: bool,
        #[command(flatten)]
        page: Paging,
    },
    /// Read the current rate limit from the account selected for this worktree.
    RateLimit {
        /// Request a fresh snapshot. Each standalone CLI invocation starts with an empty cache.
        #[arg(long)]
        force: bool,
        /// Return the original GitLab quota result, with reset time in Unix seconds.
        #[arg(long)]
        receipt: bool,
    },
    #[command(subcommand)]
    Job(Job),
    #[command(subcommand, visible_alias = "merge-request")]
    Mr(Mr),
}
#[derive(Subcommand)]
enum WorkItem {
    /// Browse the same registered project and task-page shape as the paired runtime.
    Browse {
        #[arg(long,value_parser=["issue","mr","combined"],default_value="combined")]
        kind: String,
        #[arg(long,value_parser=["opened","closed","all","merged"])]
        state: Option<String>,
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[arg(long, default_value_t = 20, alias = "per-page")]
        limit: u32,
        #[arg(long)]
        query: Option<String>,
        #[arg(long,value_parser=["authored","reviewing"])]
        involvement: Option<String>,
        #[arg(long)]
        assignee: Option<String>,
    },
    /// Read a selected GitLab issue or MR, including its discussion and review metadata.
    Details {
        #[arg(long,value_parser=["issue","mr"])]
        kind: String,
        iid: u64,
        #[arg(long)]
        skip_review_details: bool,
        #[arg(long,action=clap::ArgAction::Set)]
        mark_viewer_comments: Option<bool>,
    },
    /// Read the card identified by a GitLab host, project path and local IID.
    ByPath {
        #[arg(long)]
        host: String,
        #[arg(long)]
        path: String,
        #[arg(long,value_parser=["issue","mr"])]
        kind: String,
        iid: u64,
    },
    /// Pass a #issue IID or !MR IID, quoted in shells.
    Show {
        reference: String,
    },
    List(List),
    /// Reports unknown totals when GitLab withholds pagination counts.
    Count {
        #[arg(long, value_enum, default_value = "opened")]
        state: State,
        #[arg(long)]
        search: Option<String>,
    },
}
#[derive(Subcommand)]
enum Job {
    /// Read the selected project job's UTF-8 log (up to 8 MiB).
    Trace { id: u64 },
    /// Start a replacement for one job and verify its identity and revision.
    Retry {
        id: u64,
        #[arg(long)]
        pipeline: Option<u64>,
    },
}
#[derive(Args)]
struct Fields {
    iid: String,
    #[arg(long)]
    title: Option<String>,
    #[command(flatten)]
    text: Body,
    /// Requested GitLab issue or MR state.
    #[arg(long, value_enum,conflicts_with_all=["close","reopen"])]
    state: Option<EditState>,
    #[arg(long, conflicts_with = "reopen")]
    close: bool,
    #[arg(long)]
    reopen: bool,
    #[arg(long)]
    add_label: Vec<String>,
    #[arg(long)]
    remove_label: Vec<String>,
    /// Replace all assignees with these numeric user IDs (repeat for multiple).
    #[arg(long, conflicts_with = "clear_assignees")]
    assignee: Vec<u64>,
    #[arg(long)]
    clear_assignees: bool,
}
#[derive(Clone, Copy, ValueEnum)]
enum EditState {
    Opened,
    Closed,
}
impl Fields {
    fn into_edit(self) -> io::Result<(String, Edit)> {
        let input = Edit {
            title: self.title,
            description: self.text.read_optional()?,
            close: self
                .state
                .map(|state| matches!(state, EditState::Closed))
                .or_else(|| (self.close || self.reopen).then_some(self.close)),
            add_labels: self.add_label,
            remove_labels: self.remove_label,
            assignees: (self.clear_assignees || !self.assignee.is_empty()).then_some(self.assignee),
            ..Edit::default()
        };
        Ok((self.iid, input))
    }
}
#[derive(Args, Clone, Copy)]
struct Paging {
    #[arg(long, default_value_t=1,value_parser=clap::value_parser!(u32).range(1..))]
    page: u32,
    #[arg(long, default_value_t=20,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
}
impl From<Paging> for Page {
    fn from(p: Paging) -> Self {
        Self {
            page: p.page,
            limit: p.limit,
        }
    }
}
#[derive(Clone, Copy, ValueEnum)]
enum State {
    Opened,
    Closed,
    Merged,
    All,
}
#[derive(Args)]
struct List {
    #[arg(long, value_enum, default_value = "opened")]
    state: State,
    #[arg(long)]
    search: Option<String>,
    #[command(flatten)]
    page: Paging,
}
impl State {
    fn as_str(self) -> &'static str {
        match self {
            Self::Opened => "opened",
            Self::Closed => "closed",
            Self::Merged => "merged",
            Self::All => "all",
        }
    }
}
impl List {
    fn fetch(self, api: &GitLab, r: Resource) -> io::Result<serde_json::Value> {
        let s = self.state.as_str();
        api.list(r, s, self.search.as_deref(), self.page.into())
    }
}
#[derive(Subcommand)]
enum Issue {
    /// Upload an ordinary file up to 8 MiB and publish its link as a note on this issue.
    Attach {
        iid: String,
        file: PathBuf,
    },
    Edit {
        #[command(flatten)]
        fields: Fields,
        /// Pin the selected issue, skip already-applied changes and verify the resulting issue.
        #[arg(long,conflicts_with_all=["assignee","clear_assignees"])]
        receipt: bool,
        /// Add a username to the current issue assignees (repeatable).
        #[arg(long,conflicts_with_all=["assignee","clear_assignees"])]
        add_assignee: Vec<String>,
        /// Remove a username and keep other assignees (repeatable).
        #[arg(long,conflicts_with_all=["assignee","clear_assignees"])]
        remove_assignee: Vec<String>,
    },
    List(List),
    Show {
        iid: String,
    },
    Create {
        /// Return the verified original creation receipt.
        #[arg(long)]
        receipt: bool,
        #[arg(long)]
        title: String,
        #[command(flatten)]
        text: Body,
    },
    Comment {
        /// Verify the posted note, its parent and author, and return a runtime receipt.
        #[arg(long)]
        receipt: bool,
        iid: String,
        #[command(flatten)]
        text: Body,
    },
    Discussions {
        iid: String,
        #[command(flatten)]
        page: Paging,
    },
}
#[derive(Subcommand)]
enum Mr {
    Edit {
        #[command(flatten)]
        fields: Fields,
        /// Verify the project, revision, readiness and requested metadata and emit a runtime receipt.
        #[arg(long,conflicts_with_all=["state","close","reopen","assignee","clear_assignees"])]
        receipt: bool,
        /// Mark a draft merge request ready for review.
        #[arg(long)]
        ready_for_review: bool,
    },
    /// Replace the entire reviewer list, or remove all reviewers with --clear.
    Reviewers {
        iid: String,
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        reviewer: Vec<u64>,
        #[arg(long)]
        clear: bool,
    },
    /// Read the current MR pipeline, jobs and downstream trigger states.
    #[command(visible_alias = "checks")]
    Pipeline {
        iid: String,
        /// Require this exact MR source commit (merged-result pipelines can have a separate SHA).
        #[arg(long)]
        sha: Option<String>,
    },
    List(List),
    Show {
        iid: String,
    },
    Comment {
        /// Verify the posted note, its parent and author, and return a runtime receipt.
        #[arg(long)]
        receipt: bool,
        iid: String,
        #[command(flatten)]
        text: Body,
    },
    Discussions {
        iid: String,
        #[command(flatten)]
        page: Paging,
    },
    /// Start a general review discussion.
    Discuss {
        iid: String,
        #[command(flatten)]
        text: Body,
    },
    /// Start a discussion on a new-side diff line, using diff_refs from mr show.
    Inline {
        /// Bind the note to the current added line and verify its returned thread and position.
        #[arg(long)]
        receipt: bool,
        iid: String,
        #[arg(long)]
        base_sha: String,
        #[arg(long)]
        start_sha: String,
        #[arg(long)]
        head_sha: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        old_path: Option<String>,
        #[arg(long)]
        line: u32,
        #[command(flatten)]
        text: Body,
    },
    /// Reply using the discussion string ID printed by discussions.
    Reply {
        iid: String,
        discussion: String,
        #[command(flatten)]
        text: Body,
    },
    /// Resolve a thread, or reopen it with --unresolve.
    Resolve {
        iid: String,
        discussion: String,
        #[arg(long)]
        unresolve: bool,
    },
    /// Merge the exact source commit using the project's configured merge strategy.
    Merge {
        iid: String,
        #[arg(long)]
        sha: String,
        #[arg(long)]
        squash: bool,
    },
}
fn host_name(s: &str) -> Result<String, String> {
    ruca_workspace::gitlab::instance_origin(s)
        .map(|_| s.to_owned())
        .map_err(|e| e.to_string())
}
impl Gitlab {
    pub fn run(self, store: &Store, as_json: bool) -> io::Result<()> {
        if matches!(self.action, Action::RecentProjects) {
            let data = store.recent_gitlab_projects()?;
            return super::print(
                as_json,
                "recent",
                &data,
                [serde_json::to_string_pretty(&data)?],
            );
        }
        if let Action::RateLimit { receipt, .. } = self.action {
            if self.project_ref.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "The GitLab rate limit has no project selector",
                ));
            }
            if matches!(self.worktree.to_str(), Some("active" | "current")) {
                let cwd = std::env::current_dir()?;
                let data = if receipt {
                    GitLab::account_quota_receipt(&cwd, self.host.as_deref())?
                } else {
                    GitLab::account_rate_limit(&cwd, self.host.as_deref())?
                };
                return super::print(
                    as_json,
                    "rateLimit",
                    &data,
                    [serde_json::to_string_pretty(&data)?],
                );
            }
        }
        if self.project_ref.is_some()
            && matches!(self.action, Action::WorkItem(WorkItem::Browse { .. }))
        {
            return Err(io::Error::other(
                "Browse uses the registered checkout's GitLab project",
            ));
        }
        let (project, ws) = resolve_workspace(store, &self.worktree)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::other(
                "GitLab requires a registered Git worktree",
            ));
        }
        let mut api =
            GitLab::for_selection(&ws.path, self.host.as_deref(), self.project_ref.as_deref())?;
        let issue = Resource::Issue;
        let mr = Resource::MergeRequest;
        let (name, data) = match self.action {
            Action::RecentProjects => {
                unreachable!("owner recents handled before checkout resolution")
            }
            Action::Labels {
                page,
                names,
                picker,
            } => (
                "labels",
                if picker {
                    api.owner_project_options(
                        ruca_workspace::gitlab::selected_item::ProjectOptions::Labels,
                    )?
                } else if names {
                    api.label_names()?
                } else {
                    api.labels(page.into())?
                },
            ),
            Action::AssignableUsers {
                page,
                all,
                inherited,
            } => (
                "assignableUsers",
                if inherited {
                    api.owner_project_options(
                        ruca_workspace::gitlab::selected_item::ProjectOptions::AssignableUsers,
                    )?
                } else if all {
                    api.all_assignable_users()?
                } else {
                    api.assignable_users(page.into())?
                },
            ),
            Action::Members(p) => ("members", api.members(p.into())?),
            Action::Todos { done, page } => ("todos", api.todos(done, page.into())?),
            Action::WorkItem(WorkItem::Browse {
                kind,
                state,
                page,
                limit,
                query,
                involvement,
                assignee,
            }) => {
                use ruca_workspace::gitlab::selected_item::ListKind;
                let kind = match kind.as_str() {
                    "issue" => ListKind::Issues,
                    "mr" => ListKind::MergeRequests,
                    _ => ListKind::WorkItems,
                };
                let mut params = serde_json::json!({"page":page});
                params[if kind == ListKind::Issues {
                    "limit"
                } else {
                    "perPage"
                }] = limit.into();
                for (key, value) in [
                    ("state", state),
                    ("query", query),
                    ("involvement", involvement),
                    ("assignee", assignee),
                ] {
                    if let Some(v) = value {
                        params[key] = v.into();
                    }
                }
                (
                    "page",
                    api.owner_list_items(&project.runtime_id(), &kind.query(&params)?)?,
                )
            }
            Action::WorkItem(WorkItem::Details {
                kind,
                iid,
                skip_review_details,
                mark_viewer_comments,
            }) => (
                "workItem",
                api.owner_details(
                    if kind == "issue" {
                        Resource::Issue
                    } else {
                        Resource::MergeRequest
                    },
                    iid,
                    ruca_workspace::gitlab::selected_item::Options {
                        include_review_details: !skip_review_details,
                        mark_viewer_comments: mark_viewer_comments
                            .unwrap_or(kind == "issue" || !skip_review_details),
                    },
                )?,
            ),
            Action::WorkItem(WorkItem::ByPath {
                host,
                path,
                kind,
                iid,
            }) => {
                let card = api.owner_card(
                    &host,
                    &path,
                    if kind == "issue" {
                        Resource::Issue
                    } else {
                        Resource::MergeRequest
                    },
                    iid,
                )?;
                store.record_gitlab_project(&card, None)?;
                ("workItem", card)
            }
            Action::WorkItem(WorkItem::Show { reference }) => {
                ("workItem", api.work_item(&reference)?)
            }
            Action::WorkItem(WorkItem::List(q)) => (
                "workItems",
                api.work_items(q.state.as_str(), q.search.as_deref(), q.page.into(), false)?,
            ),
            Action::WorkItem(WorkItem::Count { state, search }) => (
                "counts",
                api.work_items(
                    state.as_str(),
                    search.as_deref(),
                    Page { page: 1, limit: 1 },
                    true,
                )?,
            ),
            Action::TestConnection => ("connection", api.test_connection()?),
            Action::RateLimit { receipt, .. } => (
                "rateLimit",
                if receipt {
                    api.quota_receipt(self.host.as_deref())
                } else {
                    api.rate_limit()?
                },
            ),
            Action::Job(Job::Trace { id }) => ("jobTrace", api.job_trace(id)?),
            Action::Job(Job::Retry { id, pipeline }) => ("job", api.retry_job(id, pipeline)?),
            Action::Issue(Issue::Edit {
                fields,
                receipt,
                add_assignee,
                remove_assignee,
            }) => {
                let (iid, mut edit) = fields.into_edit()?;
                edit.add_assignees = add_assignee;
                edit.remove_assignees = remove_assignee;
                let value = if receipt {
                    api.owner_update_issue(
                        &iid,
                        &ruca_workspace::gitlab::selected_item::IssueUpdate {
                            state: edit
                                .close
                                .map(|v| if v { "closed".into() } else { "opened".into() }),
                            title: edit.title,
                            body: edit.description,
                            add_labels: edit.add_labels,
                            remove_labels: edit.remove_labels,
                            add_assignees: edit.add_assignees,
                            remove_assignees: edit.remove_assignees,
                        },
                    )?
                } else {
                    api.edit(issue, &iid, &edit)?
                };
                ("issue", value)
            }
            Action::Mr(Mr::Edit {
                fields,
                ready_for_review,
                receipt,
            }) => {
                let (iid, mut edit) = fields.into_edit()?;
                edit.ready_for_review = ready_for_review;
                let result = if receipt {
                    api.owner_update_mr(
                        &iid,
                        ruca_workspace::gitlab::selected_item::MrUpdate {
                            title: edit.title,
                            body: edit.description,
                            add_labels: edit.add_labels,
                            remove_labels: edit.remove_labels,
                            ready_for_review: ready_for_review.then_some(true),
                        },
                    )?
                } else if let Some(close) = edit.close
                    && edit.title.is_none()
                    && edit.description.is_none()
                    && edit.add_labels.is_empty()
                    && edit.remove_labels.is_empty()
                    && edit.assignees.is_none()
                    && !ready_for_review
                {
                    api.owner_update_mr_state(&iid, close)?
                } else {
                    api.edit(mr, &iid, &edit)?
                };
                ("mergeRequest", result)
            }
            Action::Mr(Mr::Reviewers { iid, reviewer, .. }) => {
                ("mergeRequest", api.owner_update_reviewers(&iid, &reviewer)?)
            }
            Action::Issue(Issue::Attach { iid, file }) => {
                ("attachment", api.attach_to_issue(&iid, &file)?)
            }
            Action::Issue(Issue::List(q)) => ("issues", q.fetch(&api, issue)?),
            Action::Issue(Issue::Show { iid }) => ("issue", api.show(issue, &iid)?),
            Action::Issue(Issue::Create {
                title,
                text,
                receipt,
            }) => {
                let text = text.read()?;
                let value = if receipt {
                    if title.trim().is_empty() {
                        serde_json::json!({"ok":false,"error":"Title is required","errorCode":"titleRequired"})
                    } else {
                        api.owner_create_issue_receipt(
                            &ruca_workspace::gitlab::selected_item::NewIssue {
                                title: &title,
                                body: &text,
                            },
                        )
                        .unwrap_or_else(ruca_workspace::gitlab::selected_item::creation_failure)
                    }
                } else {
                    api.create_issue(&title, &text)?
                };
                ("issue", value)
            }
            Action::Issue(Issue::Comment { iid, text, receipt }) => {
                let body = text.read()?;
                (
                    "comment",
                    if receipt {
                        api.owner_add_note(issue, &iid, &body)?
                    } else {
                        api.comment(issue, &iid, &body)?
                    },
                )
            }
            Action::Issue(Issue::Discussions { iid, page }) => {
                ("discussions", api.discussions(issue, &iid, page.into())?)
            }
            Action::Mr(Mr::Pipeline { iid, sha }) => {
                ("pipeline", api.mr_pipeline(&iid, sha.as_deref())?)
            }
            Action::Mr(Mr::List(q)) => ("mergeRequests", q.fetch(&api, mr)?),
            Action::Mr(Mr::Show { iid }) => ("mergeRequest", api.show(mr, &iid)?),
            Action::Mr(Mr::Comment { iid, text, receipt }) => {
                let body = text.read()?;
                (
                    "comment",
                    if receipt {
                        api.owner_add_note(mr, &iid, &body)?
                    } else {
                        api.comment(mr, &iid, &body)?
                    },
                )
            }
            Action::Mr(Mr::Discussions { iid, page }) => {
                ("discussions", api.discussions(mr, &iid, page.into())?)
            }
            Action::Mr(Mr::Discuss { iid, text }) => {
                ("discussion", api.discuss(&iid, &text.read()?, None)?)
            }
            Action::Mr(Mr::Inline {
                iid,
                receipt,
                base_sha,
                start_sha,
                head_sha,
                path,
                old_path,
                line,
                text,
            }) => {
                let pos = Position {
                    base_sha,
                    start_sha,
                    head_sha,
                    new_path: path,
                    old_path,
                    new_line: line,
                };
                let body = text.read()?;
                if receipt {
                    ("comment", api.owner_add_inline(&iid, &body, pos)?)
                } else {
                    ("discussion", api.discuss(&iid, &body, Some(pos))?)
                }
            }
            Action::Mr(Mr::Reply {
                iid,
                discussion,
                text,
            }) => ("note", api.reply(&iid, &discussion, &text.read()?)?),
            Action::Mr(Mr::Resolve {
                iid,
                discussion,
                unresolve,
            }) => (
                "discussion",
                api.owner_resolve_discussion(&iid, &discussion, !unresolve)?,
            ),
            Action::Mr(Mr::Merge { iid, sha, squash }) => {
                ("mergeRequest", api.merge(&iid, &sha, squash)?)
            }
        };
        super::print(as_json, name, &data, [serde_json::to_string_pretty(&data)?])
    }
}

#[cfg(test)]
mod tests {
    use crate::Cli;
    use clap::Parser;
    #[test]
    fn normal_cli_accepts_native_deltas_states_ready_and_catalogs() {
        for args in [
            vec![
                "issue",
                "edit",
                "#7",
                "--add-assignee",
                "@alice",
                "--remove-assignee",
                "other",
                "--state",
                "closed",
            ],
            vec![
                "mr",
                "edit",
                "!8",
                "--ready-for-review",
                "--state",
                "opened",
            ],
            vec!["labels", "--names"],
            vec!["assignable-users", "--all"],
            vec!["rate-limit", "--force", "--host", "gitlab.com"],
        ] {
            assert!(Cli::try_parse_from(["ruca", "gitlab"].into_iter().chain(args)).is_ok());
        }
        for args in [
            vec![
                "issue",
                "edit",
                "#7",
                "--assignee",
                "4",
                "--add-assignee",
                "alice",
            ],
            vec![
                "issue",
                "edit",
                "#7",
                "--clear-assignees",
                "--remove-assignee",
                "alice",
            ],
            vec!["mr", "edit", "!8", "--state", "closed", "--reopen"],
            vec!["mr", "edit", "!8", "--add-assignee", "alice"],
            vec!["issue", "edit", "#7", "--ready-for-review"],
            vec!["labels", "--names", "--page", "2"],
            vec!["rate-limit", "--host", "user@example.invalid"],
        ] {
            assert!(Cli::try_parse_from(["ruca", "gitlab"].into_iter().chain(args)).is_err());
        }
    }
}
