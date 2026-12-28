use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use ruca_workspace::github::{self, PullAction, ReviewAction, ReviewEvent};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Pull {
    #[arg(long, global = true, default_value = "active")]
    pub worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    List,
    /// Inspect GitHub Projects v2 and edit item field values for the selected owner.
    Project(ProjectOptions),
    /// List pull requests for a branch. Supply --owner for a fork.
    ForBranch {
        branch: String,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long, default_value_t = 1)]
        page: u32,
        #[arg(long, default_value_t = 30)]
        limit: u16,
    },
    /// Read old and new text for a changed PR file. Renames use the provider's previous path.
    File {
        number: u64,
        path: String,
        #[arg(long)]
        commit: Option<String>,
    },
    /// Read queue policy, membership, position and state for this PR and its base branch.
    MergeQueue {
        number: u64,
        #[arg(long)]
        commit: Option<String>,
    },
    /// Add this exact PR head to the base branch's merge queue.
    Enqueue {
        number: u64,
        #[arg(long)]
        commit: String,
    },
    /// Remove the observed queue entry. GitHub checks the PR ID on the write.
    Dequeue {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long)]
        entry: String,
    },
    /// Inspect one check or workflow on this PR head, including annotations and failed job excerpts.
    CheckDetails {
        number: u64,
        #[arg(long)]
        commit: Option<String>,
        #[arg(long, required_unless_present = "workflow_run")]
        check_run: Option<u64>,
        #[arg(long, required_unless_present = "check_run")]
        workflow_run: Option<u64>,
        #[arg(long)]
        check_name: Option<String>,
        /// Display fallback URL returned by the check listing.
        #[arg(long)]
        url: Option<String>,
    },
    /// Rerun completed checks for this exact head. GitHub Actions jobs share one workflow request.
    RerunChecks {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long)]
        failed_only: bool,
    },
    /// List current requested user and team reviewers.
    Reviewers {
        number: u64,
    },
    RequestReviewers {
        number: u64,
        #[command(flatten)]
        names: People,
    },
    RemoveReviewers {
        number: u64,
        #[command(flatten)]
        names: People,
    },
    Draft {
        number: u64,
    },
    Ready {
        number: u64,
    },
    /// Mark a changed file as viewed. Pass --unview to clear the mark.
    Viewed {
        number: u64,
        path: String,
        #[arg(long)]
        unview: bool,
    },
    /// Resolve a review thread by GraphQL node ID. Pass --reopen to reopen it.
    Thread {
        number: u64,
        node: String,
        #[arg(long)]
        reopen: bool,
    },
    /// Add or remove the current viewer's reaction to a PR review or comment.
    Reaction {
        number: u64,
        node: String,
        #[arg(value_enum)]
        content: Reaction,
        #[arg(long)]
        remove: bool,
    },
    /// Enable auto-merge for this head using the selected merge method.
    AutoMerge {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long, value_enum, default_value = "merge")]
        method: Strategy,
    },
    DisableAutoMerge {
        number: u64,
    },
    Show {
        number: u64,
    },
    /// Read the current head's check runs, legacy statuses and approval blockers.
    Checks {
        number: u64,
        /// Require this exact 40-character head SHA.
        #[arg(long)]
        commit: Option<String>,
    },
    /// Open a pull request from a published branch. For forks use OWNER:BRANCH for --head.
    Create {
        #[arg(long)]
        head: String,
        #[arg(long)]
        base: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        draft: bool,
        #[command(flatten)]
        text: Body,
    },
    Edit {
        number: u64,
        #[arg(long)]
        title: Option<String>,
        #[command(flatten)]
        text: Body,
    },
    Close {
        number: u64,
    },
    Reopen {
        number: u64,
    },
    /// Merge only if GitHub still reports the specified head SHA.
    Merge {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long, value_enum, default_value = "merge")]
        method: Strategy,
    },
    Diff {
        number: u64,
    },
    /// List up to 100 submitted reviews. Use --page for subsequent results.
    Reviews {
        number: u64,
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    /// List inline comments, including IDs used by the reply command.
    Comments {
        number: u64,
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    /// Publish a review on this commit of the pull request.
    Review {
        number: u64,
        #[arg(value_enum)]
        event: Event,
        #[arg(long)]
        commit: String,
        #[command(flatten)]
        text: Body,
    },
    /// Publish a line or range comment on a pull request diff.
    Comment {
        number: u64,
        #[arg(long)]
        commit: String,
        #[arg(long)]
        path: String,
        #[arg(long)]
        line: u32,
        #[arg(long)]
        start_line: Option<u32>,
        /// Anchor to the deleted side of the diff.
        #[arg(long)]
        left: bool,
        #[command(flatten)]
        text: Body,
    },
    /// Reply to a top-level inline comment.
    Reply {
        number: u64,
        comment_id: u64,
        #[command(flatten)]
        text: Body,
    },
}

#[derive(Args)]
struct ProjectOptions {
    /// Default to the owner of the selected checkout.
    #[arg(long, global = true)]
    owner: Option<String>,
    #[arg(long,global=true,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    #[arg(long, global = true)]
    cursor: Option<String>,
    #[command(subcommand)]
    command: ProjectCommand,
}
#[derive(Subcommand)]
enum ProjectCommand {
    /// List labels offered by the selected checkout.
    Labels,
    /// List assignable users, including current selections missing from GitHub's suggestions.
    Assignees {
        #[arg(long = "seed-login")]
        seed_logins: Vec<String>,
    },
    /// List the selected checkout's GitHub issue types (up to 50).
    IssueTypes,
    /// Assign an enabled issue type from this checkout's GitHub repository.
    SetIssueType {
        number: u32,
        issue_type_id: String,
    },
    /// Remove the selected issue's type.
    ClearIssueType {
        number: u32,
    },

    List {
        #[arg(long)]
        query: Option<String>,
    },
    Show {
        number: u32,
    },
    /// Discover personal and organization projects visible to the selected GitHub account.
    ListAccessible,
    /// Read one saved view, its configured fields and up to 500 matching project items.
    ViewTable {
        #[arg(long,value_parser=["organization","user"])]
        owner_type: String,
        number: u32,
        #[arg(long)]
        view_id: Option<String>,
        #[arg(long)]
        view_number: Option<u32>,
        #[arg(long)]
        view_name: Option<String>,
        #[arg(long)]
        query_override: Option<String>,
    },
    /// Return every view summary for the selected user or organization project.
    ListViews {
        #[arg(long,value_parser=["organization","user"])]
        owner_type: String,
        number: u32,
    },
    /// Resolve an owner/number reference or a GitHub project URL (optionally including /views/NUMBER).
    ResolveRef {
        input: String,
    },
    Views {
        number: u32,
    },
    View {
        number: u32,
        view: u32,
    },
    Fields {
        number: u32,
    },
    /// Set one item field using the typed GitHub Projects JSON value.
    SetField {
        number: u32,
        item: String,
        field: String,
        /// Example: '{"text":"Ready"}' or '{"number":5}'.
        #[arg(long)]
        value: github::projects::FieldValue,
    },
    /// Clear an item field in the selected project.
    ClearField {
        number: u32,
        item: String,
        field: String,
    },
    /// Pass a GitHub Projects filter or use the filter saved on a specific view.
    Items {
        number: u32,
        #[arg(long, conflicts_with = "view")]
        filter: Option<String>,
        #[arg(long)]
        view: Option<u32>,
    },
}
impl ProjectOptions {
    fn run(&self, path: &Path) -> io::Result<serde_json::Value> {
        use github::projects::{self, Select};
        let edit = |number, item, field, value| {
            projects::FieldEdit {
                owner: self.owner.as_deref(),
                number,
                item,
                field,
                value,
            }
            .run(path)
        };
        let selection = match &self.command {
            ProjectCommand::ListAccessible => return projects::discovery::run(path),
            ProjectCommand::ViewTable {
                owner_type,
                number,
                view_id,
                view_number,
                view_name,
                query_override,
            } => {
                return projects::views::table::run(
                    path,
                    self.owner.as_deref(),
                    owner_type,
                    *number,
                    &projects::views::table::Selector {
                        view_id: view_id.clone(),
                        view_number: *view_number,
                        view_name: view_name.clone(),
                        query_override: query_override.clone(),
                    },
                )
                .map(|(table, _)| table);
            }
            ProjectCommand::ListViews { owner_type, number } => {
                return projects::views::run(path, |host, default| {
                    projects::views::Request::list(
                        self.owner.as_deref().unwrap_or(default),
                        owner_type,
                        *number,
                        Some(host),
                    )
                });
            }
            ProjectCommand::ResolveRef { input } => {
                return projects::views::run(path, |host, _| {
                    projects::views::Request::resolve(input, Some(host))
                });
            }
            ProjectCommand::Labels => {
                return github::lookup::field_options::FieldOptions::Labels
                    .run(path, self.owner.as_deref());
            }
            ProjectCommand::Assignees { seed_logins } => {
                return github::lookup::field_options::FieldOptions::Assignees(seed_logins)
                    .run(path, self.owner.as_deref());
            }
            ProjectCommand::IssueTypes => {
                return projects::issue_types::run(
                    path,
                    self.owner.as_deref(),
                    projects::issue_types::Edit::List,
                );
            }
            ProjectCommand::SetIssueType {
                number,
                issue_type_id,
            } => {
                return projects::issue_types::run(
                    path,
                    self.owner.as_deref(),
                    projects::issue_types::Edit::Set {
                        number: *number,
                        kind: Some(issue_type_id),
                    },
                );
            }
            ProjectCommand::ClearIssueType { number } => {
                return projects::issue_types::run(
                    path,
                    self.owner.as_deref(),
                    projects::issue_types::Edit::Set {
                        number: *number,
                        kind: None,
                    },
                );
            }
            ProjectCommand::SetField {
                number,
                item,
                field,
                value,
            } => return edit(*number, item, field, Some(value)),
            ProjectCommand::ClearField {
                number,
                item,
                field,
            } => return edit(*number, item, field, None),
            ProjectCommand::List { query } => Select::Discover {
                query: query.as_deref(),
            },
            ProjectCommand::Show { number } => Select::Project { number: *number },
            ProjectCommand::Views { number } => Select::Views { number: *number },
            ProjectCommand::View { number, view } => Select::View {
                number: *number,
                view: *view,
            },
            ProjectCommand::Fields { number } => Select::Fields { number: *number },
            ProjectCommand::Items {
                number,
                filter,
                view,
            } => Select::Items {
                number: *number,
                query: filter.as_deref(),
                view: *view,
            },
        };
        projects::read(
            path,
            self.owner.as_deref(),
            selection,
            self.limit,
            self.cursor.as_deref(),
        )
    }
}
#[derive(Args)]
#[group(required = true, multiple = true)]
struct People {
    #[arg(long = "user")]
    users: Vec<String>,
    #[arg(long = "team")]
    teams: Vec<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum Reaction {
    ThumbsUp,
    ThumbsDown,
    Laugh,
    Hooray,
    Confused,
    Heart,
    Rocket,
    Eyes,
}
impl Reaction {
    fn api(self) -> &'static str {
        match self {
            Self::ThumbsUp => "THUMBS_UP",
            Self::ThumbsDown => "THUMBS_DOWN",
            Self::Laugh => "LAUGH",
            Self::Hooray => "HOORAY",
            Self::Confused => "CONFUSED",
            Self::Heart => "HEART",
            Self::Rocket => "ROCKET",
            Self::Eyes => "EYES",
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Event {
    Approve,
    Comment,
    RequestChanges,
}

#[derive(Clone, Copy, ValueEnum)]
enum Strategy {
    Merge,
    Squash,
    Rebase,
}
impl From<Strategy> for github::MergeStrategy {
    fn from(method: Strategy) -> Self {
        match method {
            Strategy::Merge => Self::Merge,
            Strategy::Squash => Self::Squash,
            Strategy::Rebase => Self::Rebase,
        }
    }
}

fn show_pull(
    store: &ruca_workspace::Store,
    path: &Path,
    json: bool,
    action: PullAction<'_>,
) -> io::Result<()> {
    let merged = matches!(action, PullAction::Merge { .. });
    let created = matches!(action, PullAction::Create { .. });
    let data = github::pull_action(path, action)?;
    if created
        && data["number"].as_u64().is_some_and(|n| n > 0)
        && let Some(url) = data["html_url"].as_str()
    {
        store.count_created_review(url);
    }
    let summary = if merged {
        format!("Merged {}", data["sha"].as_str().unwrap_or(""))
    } else {
        format!(
            "#{} {} [{}]\n{}",
            data["number"],
            data["title"].as_str().unwrap_or(""),
            data["state"].as_str().unwrap_or(""),
            data["html_url"].as_str().unwrap_or("")
        )
    };
    super::print(
        json,
        if merged { "merge" } else { "pullRequest" },
        &data,
        [summary],
    )
}

impl Pull {
    pub fn run(self, store: &ruca_workspace::Store, path: &Path, json: bool) -> io::Result<()> {
        use github::manage::{self, Change, Reviewers};
        let display = |label: &str, value: serde_json::Value| {
            super::print(json, label, &value, [serde_json::to_string_pretty(&value)?])
        };
        let update =
            |number, change| display("pullRequestUpdate", manage::change(path, number, change)?);
        use github::lookup::{self, Lookup};
        let output = match self.action {
            Action::Project(project) => return display("project", project.run(path)?),
            Action::ForBranch {
                branch,
                owner,
                page,
                limit,
            } => {
                return display(
                    "pullRequests",
                    lookup::run(
                        path,
                        Lookup::Branch {
                            branch: &branch,
                            owner: owner.as_deref(),
                            page,
                            limit,
                        },
                    )?,
                );
            }
            Action::File {
                number,
                path: file,
                commit,
            } => {
                return display(
                    "file",
                    lookup::run(
                        path,
                        Lookup::File {
                            number,
                            path: &file,
                            commit: commit.as_deref(),
                        },
                    )?,
                );
            }
            Action::MergeQueue { number, commit } => {
                return display(
                    "mergeQueue",
                    github::merge_queue::read(path, number, commit.as_deref())?,
                );
            }
            Action::Enqueue { number, commit } => {
                return display(
                    "mergeQueue",
                    github::merge_queue::change(
                        path,
                        number,
                        &commit,
                        github::merge_queue::Change::Enqueue,
                    )?,
                );
            }
            Action::Dequeue {
                number,
                commit,
                entry,
            } => {
                return display(
                    "mergeQueue",
                    github::merge_queue::change(
                        path,
                        number,
                        &commit,
                        github::merge_queue::Change::Dequeue { entry: &entry },
                    )?,
                );
            }
            Action::CheckDetails {
                number,
                commit,
                check_run,
                workflow_run,
                check_name,
                url,
            } => {
                return display(
                    "checkDetails",
                    github::checks::details::read(
                        path,
                        github::checks::details::Selection {
                            number,
                            commit: commit.as_deref(),
                            check_run,
                            workflow_run,
                            name: check_name.as_deref(),
                            url: url.as_deref(),
                        },
                    )?,
                );
            }
            Action::RerunChecks {
                number,
                commit,
                failed_only,
            } => {
                return display(
                    "rerunChecks",
                    github::checks::rerun(path, number, &commit, failed_only)?,
                );
            }
            Action::Reviewers { number } => {
                return display(
                    "reviewers",
                    manage::reviewers(path, number, Reviewers::List, &[], &[])?,
                );
            }
            Action::RequestReviewers { number, names } => {
                return display(
                    "reviewers",
                    manage::reviewers(path, number, Reviewers::Add, &names.users, &names.teams)?,
                );
            }
            Action::RemoveReviewers { number, names } => {
                return display(
                    "reviewers",
                    manage::reviewers(path, number, Reviewers::Remove, &names.users, &names.teams)?,
                );
            }
            Action::Draft { number } => return update(number, Change::Draft(true)),
            Action::Ready { number } => return update(number, Change::Draft(false)),
            Action::Viewed {
                number,
                path: file,
                unview,
            } => {
                return update(
                    number,
                    Change::Viewed {
                        file: &file,
                        viewed: !unview,
                    },
                );
            }
            Action::Thread {
                number,
                node,
                reopen,
            } => {
                return update(
                    number,
                    Change::Thread {
                        node: &node,
                        resolved: !reopen,
                    },
                );
            }
            Action::Reaction {
                number,
                node,
                content,
                remove,
            } => {
                return update(
                    number,
                    Change::Reaction {
                        node: &node,
                        content: content.api(),
                        add: !remove,
                    },
                );
            }
            Action::AutoMerge {
                number,
                commit,
                method,
            } => {
                return update(
                    number,
                    Change::AutoMerge {
                        commit: &commit,
                        method: method.into(),
                    },
                );
            }
            Action::DisableAutoMerge { number } => return update(number, Change::DisableAutoMerge),
            Action::Checks { number, commit } => {
                let report = github::checks::read(path, number, commit.as_deref())?;
                let heading = format!(
                    "#{} {}  {} ({} passed, {} failed, {} pending, {} neutral)",
                    number,
                    report.head_sha,
                    report.summary.state,
                    report.summary.passed,
                    report.summary.failed,
                    report.summary.pending,
                    report.summary.neutral
                );
                let rows = report.checks.iter().map(|row| {
                    format!(
                        "{}  {}  {}  {}",
                        row.kind,
                        row.status,
                        row.conclusion.unwrap_or("-"),
                        row.name.escape_debug()
                    )
                });
                return super::print(
                    json,
                    "checks",
                    &report,
                    std::iter::once(heading).chain(rows),
                );
            }
            Action::Show { number } => {
                return show_pull(store, path, json, PullAction::Show(number));
            }
            Action::Create {
                head,
                base,
                title,
                text,
                draft,
            } => {
                return show_pull(
                    store,
                    path,
                    json,
                    PullAction::Create {
                        head: &head,
                        head_repo: None,
                        base: &base,
                        title: &title,
                        body: &text.read()?,
                        draft,
                    },
                );
            }
            Action::Edit {
                number,
                title,
                text,
            } => {
                return show_pull(
                    store,
                    path,
                    json,
                    PullAction::Edit {
                        number,
                        title: title.as_deref(),
                        body: text.read_optional()?.as_deref(),
                        open: None,
                    },
                );
            }
            Action::Close { number } | Action::Reopen { number } => {
                return show_pull(
                    store,
                    path,
                    json,
                    PullAction::Edit {
                        number,
                        title: None,
                        body: None,
                        open: Some(matches!(self.action, Action::Reopen { .. })),
                    },
                );
            }
            Action::Merge {
                number,
                commit,
                method,
            } => {
                return show_pull(
                    store,
                    path,
                    json,
                    PullAction::Merge {
                        number,
                        commit: &commit,
                        strategy: method.into(),
                    },
                );
            }
            Action::List => {
                let (rows, more) = github::pulls(path)?;
                if more {
                    eprintln!(
                        "ruca: showing the newest {} open pull requests, there may be more",
                        rows.len()
                    );
                }
                return super::print(
                    json,
                    "pullRequests",
                    &rows,
                    rows.iter().map(|r| format!("#{} {}", r.number, r.title)),
                );
            }
            Action::Diff { number } => {
                let changes = github::pull_diff(path, number)?;
                if !json && changes.truncated {
                    eprintln!("ruca: showing the first 256 KiB");
                }
                return super::print(json, "diff", &changes, [&changes.text]);
            }
            Action::Reviews { number, page } => github::review(
                path,
                number,
                ReviewAction::List {
                    comments: false,
                    page,
                },
            )?,
            Action::Comments { number, page } => github::review(
                path,
                number,
                ReviewAction::List {
                    comments: true,
                    page,
                },
            )?,
            Action::Review {
                number,
                event,
                commit,
                text,
            } => {
                let event = match event {
                    Event::Approve => ReviewEvent::Approve,
                    Event::Comment => ReviewEvent::Comment,
                    Event::RequestChanges => ReviewEvent::RequestChanges,
                };
                github::review(
                    path,
                    number,
                    ReviewAction::Submit {
                        event,
                        commit: &commit,
                        body: &text.read()?,
                    },
                )?
            }
            Action::Comment {
                number,
                commit,
                path: file,
                line,
                start_line,
                left,
                text,
            } => github::review(
                path,
                number,
                ReviewAction::Comment {
                    commit: &commit,
                    file: &file,
                    line,
                    start: start_line.map(|start| (start, left)),
                    left,
                    body: &text.read()?,
                },
            )?,
            Action::Reply {
                number,
                comment_id,
                text,
            } => github::review(
                path,
                number,
                ReviewAction::Reply {
                    comment: comment_id,
                    body: &text.read()?,
                },
            )?,
        };
        let rows = output
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(&output));
        super::print(
            json,
            "review",
            &output,
            rows.iter().map(|row| {
                format!(
                    "#{} {} {}\n{}\n{}",
                    row["id"],
                    row["user"]["login"].as_str().unwrap_or(""),
                    row["state"].as_str().or(row["path"].as_str()).unwrap_or(""),
                    row["body"].as_str().unwrap_or(""),
                    row["html_url"].as_str().unwrap_or("")
                )
            }),
        )
    }
}
