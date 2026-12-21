//! Sidebar choices. Older profiles used independent flags, with activity
//! winning if both sort flags were set. Persist exactly one choice per menu.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Group {
    None,
    Status,
    PullRequest,
    #[default]
    #[serde(other)]
    Project,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Sort {
    Name,
    Activity,
    Recent,
    Project,
    #[default]
    #[serde(other)]
    Manual,
}

impl Sort {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Activity => "Agent Activity",
            Self::Recent => "Recent",
            Self::Project => "Project",
            Self::Manual => "Manual",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredView")]
pub(crate) struct WorkspaceView {
    #[serde(rename = "workspace_group")]
    pub group: Group,
    #[serde(rename = "workspace_sort")]
    pub sort: Sort,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredView {
    workspace_group: Option<Group>,
    workspace_sort: Option<Sort>,
    group_by_workspace_status: bool,
    sort_by_activity: bool,
    sort_by_name: bool,
}

impl From<StoredView> for WorkspaceView {
    fn from(old: StoredView) -> Self {
        Self {
            group: old
                .workspace_group
                .unwrap_or(if old.group_by_workspace_status {
                    Group::Status
                } else {
                    Group::Project
                }),
            sort: old.workspace_sort.unwrap_or(if old.sort_by_activity {
                Sort::Activity
            } else if old.sort_by_name {
                Sort::Name
            } else {
                Sort::Manual
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Saved;

    #[test]
    fn legacy_and_future_workspace_choices_keep_unrelated_preferences() {
        for (json, group, sort) in [
            (r#"{}"#, Group::Project, Sort::Manual),
            (r#"{"sort_by_name":true}"#, Group::Project, Sort::Name),
            (
                r#"{"sort_by_name":true,"sort_by_activity":true,"group_by_workspace_status":true}"#,
                Group::Status,
                Sort::Activity,
            ),
            (
                r#"{"workspace_sort":"recent","sort_by_name":true,"workspace_group":"none"}"#,
                Group::None,
                Sort::Recent,
            ),
            (
                r#"{"workspace_sort":"project","workspace_group":"pull_request"}"#,
                Group::PullRequest,
                Sort::Project,
            ),
            (
                r#"{"workspace_sort":"future","workspace_group":"other"}"#,
                Group::Project,
                Sort::Manual,
            ),
        ] {
            let saved: Saved =
                serde_json::from_str(&format!(r#"{{"settings":{json},"zoom":1.25}}"#)).unwrap();
            assert_eq!(saved.settings.view, WorkspaceView { group, sort });
            let wire = serde_json::to_string(&saved).unwrap();
            assert!(!wire.contains("sort_by_"));
            let loaded: Saved = serde_json::from_str(&wire).unwrap();
            assert_eq!(loaded.settings.view, saved.settings.view);
            assert_eq!(loaded.zoom, Some(1.25));
        }
    }
}
