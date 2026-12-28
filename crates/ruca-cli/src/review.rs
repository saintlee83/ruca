use super::{
    body::{Body, read_text},
    print, resolve_workspace,
};
use clap::{Args, Subcommand};
use ruca_workspace::index::stack::batch::owner;
use ruca_workspace::{ProjectKind, Store, index::stack};
use std::{io, path::PathBuf};

#[derive(Args)]
pub struct Options {
    #[arg(long, default_value = "active", global = true)]
    worktree: PathBuf,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Fetch a GitHub pull request or GitLab merge request head for a new worktree.
    PrepareBase {
        #[arg(value_parser = ["pr", "mr"])]
        kind: String,
        number: std::num::NonZeroU32,
        #[arg(long, default_value = "origin")]
        remote: String,
    },
    /// Compare a stack in base-to-tip order using local refs and origin tracking data.
    Plan {
        #[arg(long)]
        base: String,
        #[arg(required = true)]
        branches: Vec<String>,
    },
    /// Create or reuse an ordered chain of published PRs or MRs.
    CreateStack {
        #[arg(long)]
        base: String,
        /// Published branch names, in base-to-tip order. Each name is its review title.
        #[arg(
            required_unless_present = "layers_file",
            conflicts_with = "layers_file"
        )]
        branches: Vec<String>,
        /// JSON array of {head,title,body?,draft?}. Use - for stdin.
        #[arg(long)]
        layers_file: Option<PathBuf>,
        /// Inspect provider branches, open reviews and stack memberships, without writing.
        #[arg(long)]
        dry_run: bool,
        /// Create ordinary GitHub PRs without using its native Stacks API.
        #[arg(long)]
        reviews_only: bool,
    },
    /// Look up the current checkout's hosted pull or merge request.
    ForBranch {
        #[arg(long)]
        linked: Option<u64>,
    },
    /// Verify whether the current checkout can open a hosted review.
    Eligibility {
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        linked: Option<u64>,
    },
    /// Open a review for one published branch pair.
    Create {
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        draft: bool,
        #[command(flatten)]
        text: Body,
    },
}
impl Options {
    pub fn run(self, store: &Store, json: bool) -> io::Result<i32> {
        let (project, ws) = resolve_workspace(store, &self.worktree)?;
        let registered = || -> io::Result<()> {
            let (p, w) = resolve_workspace(store, &ws.path)?;
            if p.kind != ProjectKind::Git || p.path != project.path || w.path != ws.path {
                return Err(io::Error::other("Registered checkout changed"));
            }
            Ok(())
        };
        let ordinary = |base: Option<&str>, action| -> io::Result<i32> {
            let result = owner::review(store, &project, &ws, base, action, registered)?;
            let code = if result.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                1
            } else {
                0
            };
            print(
                json,
                "review",
                &result,
                [serde_json::to_string_pretty(&result)?],
            )?;
            Ok(code)
        };
        match self.action {
            Action::ForBranch { linked } => {
                return ordinary(None, owner::Action::ForBranch { linked });
            }
            Action::Eligibility { base, linked } => {
                return ordinary(base.as_deref(), owner::Action::Eligibility { linked });
            }
            Action::PrepareBase {
                kind,
                number,
                remote,
            } => {
                ruca_workspace::interrupt::watch();
                registered()?;
                let (reference, commit) = ruca_workspace::index::remote::review_head(
                    store.profile_dir(),
                    &ws.path,
                    &remote,
                    &kind,
                    number,
                    &ruca_workspace::index::remote::Online::of_command(),
                )?;
                let result = serde_json::json!({"reference":reference,"commit":commit});
                print(json, "base", &result, [commit])
            }
            Action::Plan { base, branches } => {
                let result = stack::plan(&ws.path, &base, &branches)?;
                print(
                    json,
                    "stack",
                    &result,
                    [serde_json::to_string_pretty(&result)?],
                )
            }
            Action::CreateStack {
                base,
                branches,
                layers_file,
                dry_run,
                reviews_only,
            } => {
                if project.kind != ProjectKind::Git {
                    return Err(io::Error::other(
                        "Review stacks require a registered Git worktree",
                    ));
                }
                let layers: Vec<stack::batch::Layer> = if let Some(file) = layers_file {
                    serde_json::from_str(&read_text(None, Some(file))?)?
                } else {
                    branches
                        .into_iter()
                        .map(|head| stack::batch::Layer {
                            title: head.clone(),
                            head,
                            body: String::new(),
                            draft: false,
                        })
                        .collect()
                };
                let result = stack::batch::create_with_events(
                    &ws.path,
                    &base,
                    &layers,
                    dry_run,
                    reviews_only,
                    || {
                        let (current, workspace) = resolve_workspace(store, &ws.path)?;
                        if current.kind != ProjectKind::Git
                            || current.path != project.path
                            || workspace.path != ws.path
                        {
                            return Err(io::Error::other("The registered Git workspace changed"));
                        }
                        Ok(())
                    },
                    |url| store.count_created_review(url),
                )?;
                if json && !result.complete {
                    use std::io::Write;
                    let mut output = super::stdout();
                    let response = serde_json::json!({"ok":false,"error":{"message":"Review stack stopped before completion"},"result":{"stack":result}});
                    serde_json::to_writer(&mut output, &response)?;
                    writeln!(output)?;
                } else {
                    print(
                        json,
                        "stack",
                        &result,
                        [serde_json::to_string_pretty(&result)?],
                    )?;
                }
                return Ok(if result.complete { 0 } else { 1 });
            }
            Action::Create {
                base,
                head,
                title,
                draft,
                text,
            } => {
                if owner::uses_registered_creation(store, &project, &ws)? {
                    return ordinary(
                        Some(&base),
                        owner::Action::Create(stack::batch::Layer {
                            head,
                            title,
                            body: text.read()?,
                            draft,
                        }),
                    );
                }
                let pairs = stack::plan(&ws.path, &base, &[head])?;
                let result = stack::create(&ws.path, &pairs[0], &title, &text.read()?, draft)?;
                if let Some(url) = result["html_url"]
                    .as_str()
                    .or_else(|| result["web_url"].as_str())
                    && result["number"]
                        .as_u64()
                        .or_else(|| result["iid"].as_u64())
                        .is_some_and(|n| n > 0)
                {
                    store.count_created_review(url);
                }
                print(
                    json,
                    "review",
                    &result,
                    [serde_json::to_string_pretty(&result)?],
                )
            }
        }?;
        Ok(0)
    }
}
