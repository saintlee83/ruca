use clap::{Args, Subcommand};
use ruca_workspace::{self as ws, ChangeView, GitInspect, ProjectKind, Store};
use serde_json::json;
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Git {
    #[arg(long, global = true, default_value = "active")]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Args)]
struct RemoteTarget {
    /// Named remote configured in this checkout.
    #[arg(long)]
    remote: Option<String>,
    /// Remote branch. Defaults to the effective tracking or current branch.
    #[arg(long, requires = "remote")]
    branch: Option<String>,
}
#[derive(Subcommand)]
enum Action {
    /// List models available in a local Ollama server.
    Models {
        #[arg(long, default_value_t = 11434)]
        port: u16,
    },
    /// Draft a commit from staged changes, or a pull request from a local base ref.
    Draft {
        #[arg(long)]
        model: String,
        #[arg(long, default_value_t = 11434)]
        port: u16,
        #[arg(long)]
        review_base: Option<String>,
        /// Print model response deltas as JSON lines on stderr.
        #[arg(long)]
        stream: bool,
    },
    /// Inspect tracked gitlink changes and working files inside an initialized submodule.
    SubmoduleStatus {
        path: PathBuf,
        #[arg(long)]
        staged: bool,
    },
    /// Restore tracked paths from the index, or remove selected untracked paths including ignored files.
    Discard {
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
    /// Resolve one currently unmerged file from the worktree or record its deletion.
    ResolveConflict {
        #[arg(long, value_enum)]
        resolution: ConflictChoice,
        path: PathBuf,
    },
    /// List ignored files a linked checkout would lose, comparing against its main checkout.
    AtRiskLocalFiles,
    /// Fetch and prune tracking refs from the configured remote.
    Fetch {
        #[arg(long)]
        remote: Option<String>,
    },
    /// Integrate the remote branch, honoring the repository's pull policy.
    Pull {
        #[command(flatten)]
        target: RemoteTarget,
        #[arg(long)]
        ff_only: bool,
    },
    /// Publish HEAD and set its upstream. A force lease requires a fetched destination.
    Push {
        #[command(flatten)]
        target: RemoteTarget,
        #[arg(long)]
        force_with_lease: bool,
    },
    /// Fast-forward origin's default branch from the verified GitHub upstream.
    ForkSync {
        #[arg(long, value_name = "OWNER/REPOSITORY")]
        expected_upstream: String,
    },
    /// Build a public GitHub, GitLab or Bitbucket source link using local tracking refs.
    RemoteFileUrl {
        path: String,
        #[arg(long, default_value_t = 1)]
        line: u32,
        #[arg(long)]
        end_line: Option<u32>,
    },
    /// Build a hosted commit URL for origin.
    RemoteCommitUrl { commit: String },
    /// Check whether a Ruca process in this profile is mutating the selected worktree.
    MutationInFlight,
    /// Identify the current merge, rebase, cherry-pick or revert operation.
    ConflictOperation,
    Status {
        /// Include verified per-file added/removed line counts in structured status.
        #[arg(long, alias = "include-line-stats")]
        line_stats: bool,
        /// Compare this local base commit to the working tree without double-counting staged lines.
        #[arg(long)]
        branch_line_total_merge_base: Option<String>,
        #[arg(long)]
        ignored: bool,
        /// Include parent status flags for this initialized worktree-relative Git link. Repeatable.
        #[arg(long = "submodule", value_name = "PATH")]
        submodules: Vec<std::path::PathBuf>,
    },
    Diff {
        #[arg(long)]
        staged: bool,
    },
    /// List local branches, their tips and latest commit subjects.
    Branches,
    /// Create a local branch at a pinned commit without switching checkouts.
    BranchCreate {
        name: String,
        #[arg(long)]
        start: String,
    },
    /// Switch to an existing local branch. Git protects overlapping working changes.
    Switch { branch: String },
    /// Check out a pinned commit with a detached HEAD.
    Detach { commit: String },
    /// Advance HEAD only when the new commit is a fast-forward.
    FastForward { commit: String },
    /// Merge a pinned commit into the current branch using Git's normal merge rules.
    Merge { commit: String },
    /// Replay the current branch on the supplied base commit.
    Rebase { base: String },
    /// Apply an existing commit; conflicting files remain available for resolution.
    CherryPick { commit: String },
    /// Create the opposite commit without rewriting history.
    Revert { commit: String },
    /// Finish or abort a conflicted merge, rebase, cherry-pick or revert.
    Sequencer {
        #[arg(value_enum)]
        operation: Operation,
        #[arg(value_enum)]
        step: Step,
    },
    /// Show commit IDs and subjects on the current branch.
    History {
        #[arg(long, default_value_t = 30, value_parser=clap::value_parser!(u16).range(1..=1000))]
        limit: u16,
        #[arg(long, default_value_t = 0)]
        skip: u32,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    CommitDiff {
        commit: String,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    Blame {
        path: PathBuf,
        /// Inspect the committed HEAD text and attribution ranges in the selected repository.
        #[arg(long, conflicts_with_all=["start","end"])]
        committed: bool,
        /// Return unchanged if this HEAD and shallow-history marker still match.
        #[arg(long, requires = "committed")]
        known_head: Option<String>,
        #[arg(long, requires = "end")]
        start: Option<u32>,
        #[arg(long, requires = "start")]
        end: Option<u32>,
    },
    /// Stage the named files or directories. Paths are literal and relative to the worktree root.
    Stage {
        #[arg(required_unless_present = "scope", conflicts_with = "scope")]
        paths: Vec<PathBuf>,
        /// Stage all changes, or just tracked changes, across the selected checkout.
        #[arg(long, value_enum)]
        scope: Option<StageScope>,
    },
    /// Unstage the named paths while retaining their working files.
    Unstage {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// Commit the existing index, honoring the repository's Git hooks and signing settings.
    Commit {
        #[arg(
            short = 'm',
            long,
            required_unless_present = "message_file",
            conflicts_with = "message_file"
        )]
        message: Option<String>,
        #[arg(short = 'F', long, required_unless_present = "message")]
        message_file: Option<PathBuf>,
    },
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum StageScope {
    All,
    Tracked,
}
#[derive(Clone, clap::ValueEnum)]
enum Operation {
    CherryPick,
    Revert,
    Merge,
    Rebase,
    Am,
}
#[derive(Clone, clap::ValueEnum)]
enum Step {
    Continue,
    Abort,
}

#[derive(Clone, Copy, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
enum ConflictChoice {
    MarkResolved,
    KeepFile,
    KeepDeletion,
}

impl Git {
    pub fn run(self, store: &Store, json_output: bool) -> io::Result<()> {
        let (project, workspace) = super::resolve_workspace(store, &self.worktree)?;
        if project.kind != ProjectKind::Git {
            return Err(io::Error::other("Select a Git project"));
        }
        let print_view = |key: &str, data: ws::Changes| {
            if data.truncated && !json_output {
                eprintln!("ruca: showing the first 256 KiB");
            }
            super::print(json_output, key, &data, [&data.text])
        };
        let change = |operation| {
            let commit = ws::change_branch(&workspace.path, operation)?;
            super::print(json_output, "git", &json!({"commit": commit}), [&commit])
        };
        use ws::BranchAction;
        match self.action {
            Action::Models { port } => {
                let models = ws::git_draft::models(port)?;
                super::print(json_output, "models", &models, &models)
            }
            Action::Draft {
                model,
                port,
                review_base,
                stream,
            } => {
                let draft = if stream {
                    ws::git_draft::generate_streaming(
                        &project,
                        &workspace.path,
                        &model,
                        port,
                        review_base.as_deref(),
                        |chunk| eprintln!("{}", json!({"delta":chunk})),
                    )?
                } else {
                    ws::git_draft::generate(
                        &project,
                        &workspace.path,
                        &model,
                        port,
                        review_base.as_deref(),
                    )?
                };
                super::print(
                    json_output,
                    "draft",
                    &draft,
                    [draft.title.as_str(), draft.body.as_str()],
                )
            }

            Action::SubmoduleStatus { path, staged } => {
                let result = ws::index::submodule::status(&workspace.path, &path, staged)?;
                super::print(
                    json_output,
                    "submoduleStatus",
                    &result,
                    result.entries.iter().map(|r| r.path()),
                )
            }
            Action::ResolveConflict { path, resolution } => {
                use ws::index::conflict::Resolution;
                let mode = match resolution {
                    ConflictChoice::MarkResolved => Resolution::MarkResolved,
                    ConflictChoice::KeepFile => Resolution::KeepFile,
                    ConflictChoice::KeepDeletion => Resolution::KeepDeletion,
                };
                ws::index::conflict::resolve(store, &workspace.path, &path, mode)?;
                super::print(
                    json_output,
                    "git",
                    &json!({"resolved": path.to_string_lossy()}),
                    [path.display()],
                )
            }
            Action::Discard { paths } => {
                ws::index::local_files::discard(store, &workspace.path, &paths)?;
                super::print(
                    json_output,
                    "discarded",
                    &lossy(&paths),
                    paths.iter().map(|p| p.display()),
                )
            }
            Action::AtRiskLocalFiles => {
                let result = ws::index::local_files::at_risk_files(
                    &workspace.path,
                    (!workspace.is_main && !project.is_bare()).then_some(project.path.as_path()),
                )?;
                if !result.complete && !json_output {
                    eprintln!("ruca: some ignored files could not be verified");
                }
                super::print(json_output, "atRiskLocalFiles", &result, &result.paths)
            }
            Action::Fetch { remote } => print_target(
                json_output,
                ws::index::remote::transfer(
                    &workspace.path,
                    ws::index::remote::Operation::Fetch,
                    remote.as_deref(),
                    None,
                )?,
            ),
            Action::Pull { target, ff_only } => print_target(
                json_output,
                ws::index::remote::transfer(
                    &workspace.path,
                    ws::index::remote::Operation::Pull { ff_only },
                    target.remote.as_deref(),
                    target.branch.as_deref(),
                )?,
            ),
            Action::Push {
                target,
                force_with_lease,
            } => {
                use ws::index::remote::{Operation, push_destination, transfer};
                let path = &workspace.path;
                // Only a place that is not the usual one has to be named.
                if target.remote.is_none()
                    && target.branch.is_none()
                    && let Ok(to) = push_destination(path)
                    && to.asks(path)
                {
                    let named = to.repository.iter().map(|name| format!(" ({name})"));
                    return Err(std::io::Error::other(format!(
                        "Nothing was pushed. {0} would go to {2} on {1}{3}, which is not its usual place. To push there, add --remote {1} --branch {2}.",
                        to.branch,
                        to.remote,
                        to.target,
                        named.collect::<String>()
                    )));
                }
                let (remote, branch) = (target.remote.as_deref(), target.branch.as_deref());
                let push = Operation::Push { force_with_lease };
                print_target(json_output, transfer(path, push, remote, branch)?)
            }
            Action::ForkSync { expected_upstream } => {
                let result =
                    ws::index::remote::sync_fork(&workspace.path, &expected_upstream, None)?;
                super::print(
                    json_output,
                    "forkSync",
                    &result,
                    [result.reason.unwrap_or(result.status)],
                )
            }
            Action::RemoteFileUrl {
                path,
                line,
                end_line,
            } => {
                let url = ws::index::hosted::file_url(&workspace.path, &path, line, end_line)?;
                super::print(json_output, "url", &url, url.iter())
            }
            Action::RemoteCommitUrl { commit } => {
                let url = ws::index::hosted::commit_url(&workspace.path, &commit)?;
                super::print(json_output, "url", &url, url.iter())
            }
            Action::BranchCreate {
                ref name,
                ref start,
            } => change(BranchAction::Create { name, start }),
            Action::Switch { ref branch } => change(BranchAction::Switch { name: branch }),
            Action::Detach { ref commit } => change(BranchAction::Detach { commit }),
            Action::FastForward { ref commit } => change(BranchAction::FastForward { commit }),
            Action::CherryPick { ref commit } => change(BranchAction::CherryPick { commit }),
            Action::Revert { ref commit } => change(BranchAction::Revert { commit }),
            Action::Merge { ref commit } => change(BranchAction::Merge { commit }),
            Action::Rebase { ref base } => change(BranchAction::Rebase { base }),
            Action::Sequencer { operation, step } => {
                let kind = match operation {
                    Operation::CherryPick => ws::SequenceOperation::CherryPick,
                    Operation::Revert => ws::SequenceOperation::Revert,
                    Operation::Merge => ws::SequenceOperation::Merge,
                    Operation::Rebase => ws::SequenceOperation::Rebase,
                    Operation::Am => ws::SequenceOperation::Am,
                };
                change(match step {
                    Step::Continue => BranchAction::Continue(kind),
                    Step::Abort => BranchAction::Abort(kind),
                })
            }
            Action::MutationInFlight => {
                let active =
                    ws::index::activity::mutation_in_flight(store.profile_dir(), &workspace.path)?;
                super::print(
                    json_output,
                    "git",
                    &json!({"inFlight": active}),
                    [active.to_string()],
                )
            }
            Action::ConflictOperation => {
                let operation = ws::index::activity::conflict_operation(&workspace.path)?;
                super::print(json_output, "git", &operation, [operation])
            }
            Action::Status {
                line_stats,
                branch_line_total_merge_base,
                ignored,
                submodules,
            } if !submodules.is_empty()
                || ignored
                || line_stats
                || branch_line_total_merge_base.is_some() =>
            {
                let report = ws::index::status::lines::owner(
                    store,
                    &workspace.path,
                    line_stats || branch_line_total_merge_base.is_some(),
                    &submodules,
                    ws::index::status::lines::Options {
                        ignored,
                        base: branch_line_total_merge_base.as_deref(),
                        reuse: false,
                    },
                )?;
                let display = if json_output {
                    String::new()
                } else {
                    serde_json::to_string_pretty(&report)?
                };
                super::print(json_output, "status", &report, [display])
            }
            Action::Status { .. } => print_view(
                "changes",
                ws::read_changes(&workspace.path, ChangeView::Summary)?,
            ),
            Action::Diff { staged } => {
                let view = if staged {
                    ChangeView::Staged
                } else {
                    ChangeView::Unstaged
                };
                print_view("changes", ws::read_changes(&workspace.path, view)?)
            }
            Action::Branches => print_view(
                "branches",
                ws::inspect_git(&workspace.path, GitInspect::Branches)?,
            ),
            Action::History { limit, skip, path } => print_view(
                "history",
                ws::inspect_git(
                    &workspace.path,
                    GitInspect::History {
                        limit,
                        skip,
                        path: path.as_deref(),
                    },
                )?,
            ),
            Action::CommitDiff { commit, path } => print_view(
                "diff",
                ws::inspect_git(
                    &workspace.path,
                    GitInspect::CommitDiff {
                        commit: &commit,
                        path: path.as_deref(),
                    },
                )?,
            ),
            Action::Blame {
                path,
                committed: true,
                known_head,
                ..
            } => {
                let report =
                    ws::index::committed::blame_at(&workspace.path, &path, known_head.as_deref())?;
                let mut lines = Vec::new();
                if let Some(ranges) = report["ranges"].as_array() {
                    lines.push(format!("HEAD {}", report["headOid"].as_str().unwrap_or("")));
                    for r in ranges.chunks_exact(3) {
                        let start = r[0].as_u64().unwrap_or(1);
                        let last = start + r[1].as_u64().unwrap_or(1).saturating_sub(1);
                        let c = &report["commits"][r[2].as_u64().unwrap_or(0) as usize];
                        lines.push(format!(
                            "{start}-{last} {} {} {}",
                            c["oid"].as_str().unwrap_or(""),
                            c["author"].as_str().unwrap_or(""),
                            c["summary"].as_str().unwrap_or("")
                        ));
                    }
                } else {
                    lines.push(report["kind"].as_str().unwrap_or("unavailable").into());
                }
                super::print(json_output, "blame", &report, lines)
            }
            Action::Blame {
                path, start, end, ..
            } => print_view(
                "blame",
                ws::inspect_git(
                    &workspace.path,
                    GitInspect::Blame {
                        path: &path,
                        lines: start.zip(end),
                    },
                )?,
            ),
            Action::Stage {
                scope: Some(scope), ..
            } => {
                let all = matches!(scope, StageScope::All);
                let links = if all {
                    store.shared_link_paths(&project)?
                } else {
                    Default::default()
                };
                ws::index::scoped::stage(&workspace.path, all, &links, None)?;
                let label = if all { "all" } else { "tracked" };
                super::print(json_output, "stagedScope", &label, [label])
            }
            Action::Stage {
                ref paths,
                scope: None,
            }
            | Action::Unstage { ref paths } => {
                let stage = matches!(self.action, Action::Stage { .. });
                ws::stage_paths(&workspace.path, paths, stage)?;
                super::print(
                    json_output,
                    if stage { "staged" } else { "unstaged" },
                    &lossy(paths),
                    paths.iter().map(|p| p.display()),
                )
            }
            Action::Commit {
                message,
                message_file,
            } => {
                let message = crate::body::read_text(message, message_file)?;
                let output = ws::commit_staged(&workspace.path, &message)?;
                super::print(json_output, "commit", &json!({"output":output}), [&output])
            }
        }
    }
}

/// The work is done by now, so a name that JSON cannot carry must not turn it into a failure.
fn lossy(paths: &[PathBuf]) -> Vec<std::borrow::Cow<'_, str>> {
    paths.iter().map(|path| path.to_string_lossy()).collect()
}

fn print_target(json_output: bool, target: ws::index::remote::Target) -> io::Result<()> {
    let label = target.branch.as_ref().map_or_else(
        || target.remote.clone(),
        |b| format!("{}/{b}", target.remote),
    );
    super::print(json_output, "git", &target, [label])
}
