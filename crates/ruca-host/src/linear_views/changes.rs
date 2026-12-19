//! Approval keys pair a named account with an immutable team, issue, or
//! ordered pair. Only a separately approved issue reader can inspect bodies.
use super::{
    BTreeSet, DENIED, Fault, Grants, INVALID, Result, Store, Value, bounded, ensure, io, json,
};
use ruca_remote::linear_change::{
    Command::{self, *},
    Relation,
};
use ruca_workspace::linear::{
    IssueFields, Relation as Local,
    shared_views::{IssueRead, changes::Change},
};
use uuid::Uuid;

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Create issues only in the selected account and team.
    #[arg(long,num_args=2,value_names=["ACCOUNT","TEAM_UUID"],action=clap::ArgAction::Append)]
    create_linear_issues: Vec<String>,
    /// Create single-team projects in the selected account.
    #[arg(long,num_args=2,value_names=["ACCOUNT","TEAM_UUID"],action=clap::ArgAction::Append)]
    create_linear_projects: Vec<String>,
    /// Edit this issue's text, priority, estimate and due date.
    #[arg(long,num_args=2,value_names=["ACCOUNT","ISSUE_UUID"],action=clap::ArgAction::Append)]
    edit_linear_issue: Vec<String>,
    /// Attach links to exactly this Linear issue.
    #[arg(long,num_args=2,value_names=["ACCOUNT","ISSUE_UUID"],action=clap::ArgAction::Append)]
    link_linear_issue: Vec<String>,
    /// Add relationships only for this ordered issue pair.
    #[arg(long,num_args=3,value_names=["ACCOUNT","ISSUE_UUID","OTHER_UUID"],action=clap::ArgAction::Append)]
    relate_linear_issues: Vec<String>,
}
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Right {
    CreateIssue,
    CreateProject,
    EditIssue,
    Attach,
    Pair,
}
pub(super) struct Permissions(BTreeSet<(String, Right, Uuid, Option<Uuid>)>);
impl Permissions {
    pub(super) fn parse(options: &Options) -> Result<Self> {
        let mut permits = BTreeSet::new();
        for (right, values, n) in [
            (Right::CreateIssue, &options.create_linear_issues, 2),
            (Right::CreateProject, &options.create_linear_projects, 2),
            (Right::EditIssue, &options.edit_linear_issue, 2),
            (Right::Attach, &options.link_linear_issue, 2),
            (Right::Pair, &options.relate_linear_issues, 3),
        ] {
            for row in values.chunks_exact(n) {
                let id: Uuid = row[1].parse()?;
                let other: Option<Uuid> = row.get(2).map(|v| v.parse()).transpose()?;
                ensure!(
                    !id.is_nil() && other.is_none_or(|v| v != id && !v.is_nil()),
                    "Choose distinct Linear UUIDs"
                );
                ensure!(
                    permits.insert((row[0].clone(), right, id, other)),
                    "Duplicate Linear change approval"
                );
            }
        }
        ensure!(
            permits.len() <= 128,
            "Choose up to 128 exact Linear change approvals"
        );
        Ok(Self(permits))
    }
    pub(super) fn names(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|v| &v.0)
    }
}
const BUSY: Fault = ("busy", "Linear requests are currently busy");
const UNKNOWN: Fault = (
    "linear_write_unconfirmed",
    "Check the selected object and UUID in Linear before retrying",
);
const READ_FAILED: Fault = (
    "linear_unavailable",
    "Could not verify the selected issue context",
);

impl Grants {
    pub(crate) fn changes_enabled(&self) -> bool {
        !self.changes.0.is_empty()
    }
    pub(crate) fn context_enabled(&self) -> bool {
        !self.issue_names.is_empty()
    }
    pub(crate) fn change(
        &self,
        store: &Store,
        method: &str,
        mut params: Value,
    ) -> Result<Value, Fault> {
        if (method == "linear.issueContext" && !self.context_enabled())
            || (method != "linear.issueContext" && !self.changes_enabled())
        {
            return Err(DENIED);
        }
        let key: Uuid = serde_json::from_value(
            params
                .as_object_mut()
                .and_then(|p| p.remove("workspaceId"))
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        let workspace = key.to_string();
        let account = self
            .accounts
            .iter()
            .find(|a| a.workspace == workspace)
            .ok_or(DENIED)?;
        let command: Command =
            serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let edit = |id, right, other| {
            if !self
                .changes
                .0
                .contains(&(account.name.clone(), right, id, other))
            {
                return Err(DENIED);
            }
            Ok(())
        };
        if let Context { issue_id, comments } = &command {
            if *comments > 5 {
                return Err(INVALID);
            }
            if !self.issue_names.contains(&account.name)
                || *comments > 0 && !self.comment_names.contains(&account.name)
            {
                return Err(DENIED);
            }
            let _slot = self.slots.try_acquire().map_err(|_| BUSY)?;
            let id = issue_id.to_string();
            let issue = account
                .issues(store, IssueRead::Show(&id))
                .map_err(|_| READ_FAILED)?;
            if issue["id"] != id {
                return Err(READ_FAILED);
            }
            let mut result = json!({"workspaceId":workspace,"issue":issue});
            if *comments > 0 {
                let mut rows = account.comments(store, &id).map_err(|_| READ_FAILED)?;
                // The workspace projection has already sorted timestamps by instant.
                let selected = rows.as_array_mut().ok_or(READ_FAILED)?;
                selected.reverse();
                selected.truncate(usize::from(*comments));
                result["comments"] = rows;
            }
            account.check(store).map_err(|_| DENIED)?;
            return bounded(result);
        }
        let mut fields = IssueFields::default();
        let change = match &command {
            Context { .. } => return Err(INVALID),
            Create {
                team_id,
                write_id,
                title,
                description,
            }
            | Task {
                team_id,
                write_id,
                title,
                description,
                ..
            } => {
                edit(*team_id, Right::CreateIssue, None)?;
                fields.title = Some(title.clone());
                fields.description = description.clone();
                if let Task {
                    priority,
                    estimate,
                    due_date,
                    ..
                } = &command
                {
                    fields.priority = *priority;
                    fields.estimate = estimate.map(Some);
                    fields.due_date = due_date.clone().map(Some);
                }
                Change::Issue {
                    team: *team_id,
                    id: *write_id,
                    fields: &fields,
                }
            }
            Project {
                team_id,
                write_id,
                name,
                description,
            } => {
                edit(*team_id, Right::CreateProject, None)?;
                Change::Project {
                    team: *team_id,
                    id: *write_id,
                    name,
                    description: description.as_deref(),
                }
            }
            Edit {
                issue_id,
                updated_at,
                title,
                description,
            }
            | Save {
                issue_id,
                updated_at,
                title,
                description,
                ..
            } => {
                edit(*issue_id, Right::EditIssue, None)?;
                fields.title = title.clone();
                fields.description = description.clone();
                if let Save {
                    priority,
                    estimate,
                    clear_estimate,
                    due_date,
                    clear_due_date,
                    ..
                } = &command
                {
                    if *clear_estimate && estimate.is_some()
                        || *clear_due_date && due_date.is_some()
                    {
                        return Err(INVALID);
                    }
                    fields.priority = *priority;
                    fields.estimate = if *clear_estimate {
                        Some(None)
                    } else {
                        estimate.map(Some)
                    };
                    fields.due_date = if *clear_due_date {
                        Some(None)
                    } else {
                        due_date.clone().map(Some)
                    };
                }
                Change::Edit {
                    issue: *issue_id,
                    updated_at,
                    fields: &fields,
                }
            }
            Link {
                issue_id,
                write_id,
                title,
                url,
            } => {
                edit(*issue_id, Right::Attach, None)?;
                Change::Link {
                    issue: *issue_id,
                    id: *write_id,
                    title,
                    url,
                }
            }
            Relate {
                issue_id,
                other,
                write_id,
                relation,
            } => {
                edit(*issue_id, Right::Pair, Some(*other))?;
                let kind = match relation {
                    Relation::Blocks => Local::Blocks,
                    Relation::BlockedBy => Local::BlockedBy,
                    Relation::RelatedTo => Local::RelatedTo,
                    Relation::DuplicateOf => Local::DuplicateOf,
                };
                Change::Relate {
                    issue: *issue_id,
                    other: *other,
                    id: *write_id,
                    kind,
                }
            }
        };
        let _slots = self.slots.try_acquire_many(2).map_err(|_| BUSY)?;
        account.change(store, change).map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => DENIED,
            io::ErrorKind::AlreadyExists => (
                "linear_issue_changed",
                "Read the latest issue before editing",
            ),
            io::ErrorKind::InvalidInput => INVALID,
            _ => UNKNOWN,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn change_permissions_are_directional_and_cannot_substitute_a_team_or_organization() {
        use clap::Parser;
        #[derive(Parser)]
        struct TestCli {
            #[command(flatten)]
            options: Options,
        }
        let issue = Uuid::new_v4();
        let other = Uuid::new_v4();
        let args = TestCli::parse_from([
            "test",
            "--relate-linear-issues",
            "one",
            &issue.to_string(),
            &other.to_string(),
            "--create-linear-issues",
            "two",
            &issue.to_string(),
            "--link-linear-issue",
            "one",
            &other.to_string(),
        ]);
        let permissions = Permissions::parse(&args.options).unwrap();
        let permits = |account: &str, right, id, b| {
            permissions.0.contains(&(account.to_string(), right, id, b))
        };
        assert!(permits("one", Right::Pair, issue, Some(other)));
        assert!(!permits("one", Right::Pair, other, Some(issue)));
        assert!(!permits("one", Right::EditIssue, issue, None));
        assert!(permits("two", Right::CreateIssue, issue, None));
        assert!(!permits("two", Right::CreateProject, issue, None));
        assert!(!permits("one", Right::CreateIssue, issue, None));
        assert!(permits("one", Right::Attach, other, None));
    }
}
