//! Per-operation grants. The registration, direct origin, configured account,
//! numeric repository, author and issue/PR are checked again before a write.
use super::{CheckGrants, DENIED, Fault, INVALID, Path, PathBuf, Store, Value, binding};
use anyhow::{Context, Result, ensure};
use ruca_remote::github_change::Command::{self, *};
use ruca_remote::github_change::Strategy;
use ruca_sessions::gitlab_issues::Attempt;
use ruca_workspace::github::checks::details::{TargetKind, Write, WriteTarget};
use ruca_workspace::github::{MergeStrategy, STACK_AUTO_MERGE, STACK_MERGE, manage::Change};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

const UNCONFIRMED: Fault = (
    "github_change_unconfirmed",
    "No verified GitHub receipt is available. Inspect the issue or PR before making another request.",
);
const CHANGED: Fault = (
    "github_item_changed",
    "Check the selected GitHub project, item, author and reviewed revision",
);

/// Why nothing was sent, or what became of it once it was.
fn fault(error: &std::io::Error, attempted: bool, right: Right) -> Fault {
    match (attempted, error.kind()) {
        (true, _) => UNCONFIRMED,
        (_, std::io::ErrorKind::Unsupported) if right == Right::Merge => {
            ("github_pull_stacked", STACK_MERGE)
        }
        (_, std::io::ErrorKind::Unsupported) => ("github_pull_stacked", STACK_AUTO_MERGE),
        _ => CHANGED,
    }
}

#[derive(PartialEq, Clone, Copy, Debug, Eq, PartialOrd, Ord)]
enum Right {
    Create,
    Upload,
    Issue,
    Comment,
    UpdateComment(u64),
    RemoveComment(u64),
    Pull,
    Review,
    Manage,
    Automatic,
    Checks,
    Merge,
}
impl Right {
    fn kind(self, n: u64) -> TargetKind {
        match self {
            Self::Create => TargetKind::Create,
            Self::Upload => TargetKind::Attachment,
            Self::Issue | Self::Comment | Self::UpdateComment(_) | Self::RemoveComment(_) => {
                TargetKind::Issue(n)
            }
            Self::Pull
            | Self::Review
            | Self::Merge
            | Self::Manage
            | Self::Automatic
            | Self::Checks => TargetKind::Pull(n),
        }
    }
}

struct Selection {
    target: WriteTarget,
    head: Option<String>,
}
pub(crate) struct Writes {
    grants: CheckGrants,
    targets: BTreeMap<(PathBuf, Right, u64), Selection>,
}

impl Writes {
    pub(crate) async fn open(
        store: &Store,
        o: &crate::options::ReviewOptions,
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        let mut specs = BTreeMap::new();
        for project in &o.upload_github_images {
            specs.insert(
                (ruca_workspace::canonical_path(project)?, Right::Upload, 0),
                None,
            );
        }
        for project in &o.create_github_issues {
            let path = ruca_workspace::canonical_path(project)?;
            specs.insert((path, Right::Create, 0), None);
        }
        for (entries, deleting) in [
            (&o.edit_github_comment, false),
            (&o.delete_github_comment, true),
        ] {
            for fields in entries.chunks_exact(3) {
                let path = ruca_workspace::canonical_path(Path::new(&fields[0]))?;
                let issue = fields[1].parse::<u64>()?;
                let comment = fields[2].parse::<u64>()?;
                ensure!(
                    [issue, comment]
                        .iter()
                        .all(|id| (1..=9_007_199_254_740_991).contains(id)),
                    "Select positive issue and comment IDs"
                );
                let right = if deleting {
                    Right::RemoveComment(comment)
                } else {
                    Right::UpdateComment(comment)
                };
                ensure!(
                    specs.insert((path, right, issue), None).is_none(),
                    "Duplicate issue comment permission"
                );
            }
        }
        for (right, values, width) in [
            (Right::Issue, &o.edit_github_issue, 2),
            (Right::Comment, &o.comment_github_issue, 2),
            (Right::Pull, &o.edit_github_pr, 2),
            (Right::Review, &o.review_github_pr, 3),
            (Right::Merge, &o.merge_github_pr, 3),
            (Right::Manage, &o.manage_github_pr, 3),
            (Right::Automatic, &o.auto_merge_github_pr, 3),
            (Right::Checks, &o.rerun_github_checks, 3),
        ] {
            for fields in values.chunks_exact(width) {
                let number = fields[1].parse::<u64>()?;
                ensure!(
                    (1..=9_007_199_254_740_991).contains(&number),
                    "Choose a positive GitHub item number"
                );
                let path = ruca_workspace::canonical_path(Path::new(&fields[0]))?;
                let head = fields.get(2).cloned();
                ensure!(
                    head.as_ref()
                        .is_none_or(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                    "Approve the exact GitHub PR head SHA"
                );
                ensure!(
                    specs.insert((path, right, number), head).is_none(),
                    "Choose each GitHub permission once"
                );
            }
        }
        ensure!(
            specs.len() <= 32,
            "Choose at most 32 GitHub write permissions"
        );
        let paths = specs
            .keys()
            .map(|(path, _, _)| path.clone())
            .collect::<std::collections::BTreeSet<_>>();
        let grants = CheckGrants::open(store, &paths.into_iter().collect::<Vec<_>>(), credentials)?;
        if specs.is_empty() {
            return Ok(Self {
                grants,
                targets: BTreeMap::new(),
            });
        }
        tokio::task::spawn_blocking(move || {
            let mut targets = BTreeMap::new();
            for ((path, right, n), head) in specs {
                let (pin, _, _) = grants
                    .bindings
                    .get(&path)
                    .context("Choose an approved GitHub project")?;
                ensure!(
                    pin.has_project_account(),
                    "Select a named account for GitHub writes"
                );
                ensure!(
                    right != Right::Upload || pin.project_host() == "github.com",
                    "GitHub image uploads require a GitHub.com origin"
                );
                let target = pin.write_target(right.kind(n)).map_err(|_| {
                    anyhow::anyhow!(
                        "Could not verify the GitHub repository, author and selected item"
                    )
                })?;
                targets.insert((path, right, n), Selection { head, target });
            }
            Ok(Self { grants, targets })
        })
        .await?
    }
    pub(crate) fn enabled(&self) -> bool {
        self.targets
            .keys()
            .any(|(_, right, _)| *right != Right::Upload)
    }
    pub(crate) fn can_upload(&self) -> bool {
        self.targets
            .keys()
            .any(|(_, right, _)| *right == Right::Upload)
    }
    fn upload(
        &self,
        store: &Store,
        grant: &super::Grant,
        request: Uuid,
        params: Value,
    ) -> Result<Value, Fault> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use ruca_sessions::gitlab_issues::Upload as Receipt;
        let key = &grant.project.path;
        let target = &self
            .targets
            .get(&(key.clone(), Right::Upload, 0))
            .ok_or(DENIED)?
            .target;
        let (pin, _, slots) = self.grants.bindings.get(key).ok_or(DENIED)?;
        let _slot = slots
            .try_acquire_many(4)
            .map_err(|_| ("github_busy", "A change is already being processed"))?;
        let command: Command = serde_json::from_value(json!({"github.uploadAttachment":params}))
            .map_err(|_| INVALID)?;
        let Upload { content_base64 } = command else {
            return Err(INVALID);
        };
        if content_base64.len() > 3 * 1024 * 1024 {
            return Err(INVALID);
        }
        let bytes = STANDARD.decode(&content_base64).map_err(|_| INVALID)?;
        if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
            return Err(INVALID);
        }
        ruca_sessions::chat::attachments::temporary_image_suffix(&bytes).map_err(|_| INVALID)?;
        let current = || binding(grant, store).is_ok_and(|now| now == *pin);
        if !current()
            || pin
                .write_target(TargetKind::Attachment)
                .map_err(|_| CHANGED)?
                != *target
            || !current()
        {
            return Err(CHANGED);
        }
        let contents = serde_json::to_string(&(
            pin.project_host(),
            target.repository,
            target.actor,
            content_base64,
        ))
        .map_err(|_| INVALID)?;
        let attempt = Receipt::reserve(store.profile_dir(), &request.to_string(), &contents)
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::InvalidInput => (
                    "request_conflict",
                    "This request UUID is bound to another upload or action",
                ),
                _ => UNCONFIRMED,
            })?;
        let (asset, replayed) = match attempt {
            Receipt::Unknown => return Err(UNCONFIRMED),
            Receipt::Confirmed { asset } => (asset, true),
            Receipt::New(claim) => {
                let asset = pin
                    .upload_image(target, request, bytes, current)
                    .map_err(|_| UNCONFIRMED)?;
                claim.confirm_upload(&asset).map_err(|_| UNCONFIRMED)?;
                (asset, false)
            }
        };
        if !current() {
            return Err(UNCONFIRMED);
        }
        Ok(
            json!({"url":format!("https://github.com/user-attachments/assets/{asset}"),"requestId":request,"replayed":replayed}),
        )
    }
    pub(crate) fn query(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        let method = if method.starts_with("github.project.") {
            self.grants.resolve_slug(store, &mut params)?;
            match method {
                "github.project.updateIssueBySlug" => "github.updateIssue",
                "github.project.addIssueCommentBySlug" => "github.addIssueComment",
                "github.project.updateIssueCommentBySlug" => "ruca.github.editComment",
                "github.project.deleteIssueCommentBySlug" => "ruca.github.deleteComment",
                "github.project.updatePullRequestBySlug" if params.get("title").is_some() => {
                    "github.updatePRTitle"
                }
                "github.project.updatePullRequestBySlug" if params.get("open").is_some() => {
                    "github.updatePRState"
                }
                "github.project.updatePullRequestBySlug" => "github.updatePR",
                _ => return Err(INVALID),
            }
        } else {
            method
        };
        let grant = self.grants.projects.select(store, &params)?;
        let fields = params.as_object_mut().ok_or(INVALID)?;
        fields.remove("repo");
        let request = fields
            .remove("requestId")
            .and_then(|v| v.as_str()?.parse::<Uuid>().ok())
            .ok_or(INVALID)?;
        if request.is_nil() {
            return Err(INVALID);
        }
        if method == "github.uploadAttachment" {
            return self.upload(store, grant, request, params);
        }
        let contents = params.clone();
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let (right, number, head, change) = match &command {
            Upload { .. } => return Err(INVALID),
            Create { title, body } => (Right::Create, 0, None, Write::Create { title, body }),
            Comment { number, body } => (Right::Comment, *number, None, Write::Comment { body }),
            EditComment {
                number,
                comment_id,
                updated_at,
                body,
            } => (
                Right::UpdateComment(*comment_id),
                *number,
                None,
                Write::ChangeComment {
                    id: *comment_id,
                    updated: updated_at,
                    body: Some(body),
                },
            ),
            DeleteComment {
                number,
                comment_id,
                updated_at,
            } => (
                Right::RemoveComment(*comment_id),
                *number,
                None,
                Write::ChangeComment {
                    id: *comment_id,
                    updated: updated_at,
                    body: None,
                },
            ),
            EditIssue {
                number,
                updated_at,
                title,
                body,
                open,
            } => (
                Right::Issue,
                *number,
                None,
                Write::Edit {
                    updated: updated_at,
                    title: title.as_deref(),
                    body: body.as_deref(),
                    open: *open,
                },
            ),
            EditPr {
                number,
                updated_at,
                body,
            } => (
                Right::Pull,
                *number,
                None,
                Write::Edit {
                    updated: updated_at,
                    title: None,
                    body: Some(body),
                    open: None,
                },
            ),
            Title {
                number,
                updated_at,
                title,
            } => (
                Right::Pull,
                *number,
                None,
                Write::Edit {
                    updated: updated_at,
                    title: Some(title),
                    body: None,
                    open: None,
                },
            ),
            State {
                number,
                updated_at,
                open,
            } => (
                Right::Pull,
                *number,
                None,
                Write::Edit {
                    updated: updated_at,
                    title: None,
                    body: None,
                    open: Some(*open),
                },
            ),
            Review {
                number,
                head,
                path,
                line,
                left,
                body,
            } => (
                Right::Review,
                *number,
                Some(head),
                Write::Review {
                    head,
                    path,
                    line: *line,
                    left: *left,
                    body,
                },
            ),
            Reply {
                number,
                head,
                parent,
                body,
            } => (
                Right::Review,
                *number,
                Some(head),
                Write::Reply {
                    head,
                    parent: *parent,
                    body,
                },
            ),
            Draft { number, head } | Ready { number, head } => (
                Right::Manage,
                *number,
                Some(head),
                Write::Manage {
                    head,
                    change: Change::Draft(matches!(&command, Draft { .. })),
                },
            ),
            RequestReviewers {
                number,
                head,
                users,
                teams,
            }
            | RemoveReviewers {
                number,
                head,
                users,
                teams,
            } => (
                Right::Manage,
                *number,
                Some(head),
                Write::Reviewers {
                    head,
                    users,
                    teams,
                    add: matches!(&command, RequestReviewers { .. }),
                },
            ),
            Thread {
                number,
                node,
                head,
                resolved,
            } => (
                Right::Manage,
                *number,
                Some(head),
                Write::Manage {
                    head,
                    change: Change::Thread {
                        node,
                        resolved: *resolved,
                    },
                },
            ),
            Reaction {
                number,
                node,
                head,
                content,
                add,
            } => (
                Right::Manage,
                *number,
                Some(head),
                Write::Manage {
                    head,
                    change: Change::Reaction {
                        node,
                        content,
                        add: *add,
                    },
                },
            ),
            Viewed {
                number,
                path,
                head,
                viewed,
            } => (
                Right::Manage,
                *number,
                Some(head),
                Write::Manage {
                    head,
                    change: Change::Viewed {
                        file: path,
                        viewed: *viewed,
                    },
                },
            ),
            AutoMerge {
                number,
                head,
                strategy,
            } => {
                let change = match strategy {
                    Strategy::Off => Change::DisableAutoMerge,
                    Strategy::Merge => Change::AutoMerge {
                        commit: head,
                        method: MergeStrategy::Merge,
                    },
                    Strategy::Rebase => Change::AutoMerge {
                        commit: head,
                        method: MergeStrategy::Rebase,
                    },
                    Strategy::Squash => Change::AutoMerge {
                        commit: head,
                        method: MergeStrategy::Squash,
                    },
                };
                (
                    Right::Automatic,
                    *number,
                    Some(head),
                    Write::Manage { head, change },
                )
            }
            Rerun { number, head, all } => (
                Right::Checks,
                *number,
                Some(head),
                Write::Rerun {
                    head,
                    failed_only: !*all,
                },
            ),
            Merge { number, head } => (Right::Merge, *number, Some(head), Write::Merge { head }),
        };
        let key = &grant.project.path;
        let approved = self
            .targets
            .get(&(key.clone(), right, number))
            .filter(|v| v.head.as_ref() == head)
            .ok_or(DENIED)?;
        let (pin, _, slots) = self.grants.bindings.get(key).ok_or(DENIED)?;
        let _slot = slots.try_acquire_many(4).map_err(|_| {
            (
                "github_busy",
                "This project already has a GitHub change in progress",
            )
        })?;
        let current = || binding(grant, store).is_ok_and(|now| now == *pin);
        if !current() {
            return Err(DENIED);
        }
        let target = &approved.target;
        if pin.write_target(target.kind).map_err(|_| CHANGED)? != *target || !current() {
            return Err(CHANGED);
        }
        let contents = serde_json::to_string(&(
            pin.project_host(),
            target.repository,
            target.actor,
            target.item,
            contents,
        ))
        .map_err(|_| INVALID)?;
        let attempt =
            Attempt::reserve_github(store.profile_dir(), &request.to_string(), method, &contents)
                .map_err(|e| match e.kind() {
                std::io::ErrorKind::InvalidInput => (
                    "request_conflict",
                    "This GitHub request UUID was already used with different content",
                ),
                _ => UNCONFIRMED,
            })?;
        let (object, number, replayed) = match attempt {
            Attempt::Unknown => return Err(UNCONFIRMED),
            Attempt::Confirmed { id, iid } => (id, iid, true),
            Attempt::New(claim) => {
                let mut attempted = false;
                let result = pin
                    .write_item(store, target, change, || {
                        let active = current();
                        attempted |= active;
                        active
                    })
                    .map_err(|error| fault(&error, attempted, right))?;
                claim
                    .confirm(result.object, result.number)
                    .map_err(|_| UNCONFIRMED)?;
                (result.object, result.number, false)
            }
        };
        if !current() {
            return Err(UNCONFIRMED);
        }
        Ok(
            json!({"requestId":request,"repository":pin.slug(),"objectId":object,"number":number,"replayed":replayed}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_is_named_only_while_nothing_was_sent() {
        let stacked = std::io::Error::from(std::io::ErrorKind::Unsupported);
        let other = std::io::Error::from(std::io::ErrorKind::InvalidInput);
        assert_eq!(fault(&stacked, false, Right::Merge).1, STACK_MERGE);
        assert_eq!(fault(&stacked, false, Right::Automatic).1, STACK_AUTO_MERGE);
        assert_eq!(fault(&stacked, true, Right::Merge), UNCONFIRMED);
        assert_eq!(fault(&other, false, Right::Merge), CHANGED);
    }
}
