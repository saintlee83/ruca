//! Accept only the metadata promised by the paired agent watch capabilities.
use super::{Result, Topic, Uuid, Value, ensure};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) enum Feed {
    Completions(Option<Uuid>),
    Availability,
}

fn fields(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|m| keys.len() == m.len() && keys.iter().all(|k| m.contains_key(*k)))
}

fn uuid(value: &Value) -> Option<Uuid> {
    let raw = value.as_str()?;
    let id = Uuid::parse_str(raw).ok()?;
    (!id.is_nil() && raw == id.to_string()).then_some(id)
}

fn completion(value: &Value, selected: Option<Uuid>) -> bool {
    let scope = &value["scope"];
    fields(
        value,
        &["sessionId", "turnId", "scope", "completedAt", "outcome"],
    ) && uuid(&value["sessionId"]).is_some_and(|id| selected.is_none_or(|s| s == id))
        && value["turnId"].as_str().is_some_and(|s| {
            s.parse::<u64>()
                .is_ok_and(|n| (1..=9_007_199_254_740_991).contains(&n) && s == n.to_string())
        })
        && value["completedAt"]
            .as_u64()
            .is_some_and(|n| (1..=9_007_199_254_740_991).contains(&n))
        && matches!(
            value["outcome"].as_str(),
            Some("success" | "failure" | "cancellation")
        )
        && fields(
            scope,
            &[
                "workspaceId",
                "workspaceKind",
                "executionHostId",
                "wslDistro",
            ],
        )
        && scope["executionHostId"] == "local"
        && scope["wslDistro"].is_null()
        && matches!(
            scope["workspaceKind"].as_str(),
            Some("git-worktree" | "folder")
        )
        && scope["workspaceId"]
            .as_str()
            .and_then(|s| s.strip_prefix("worktree-"))
            .is_some_and(|key| {
                key.len() == 32
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
}

#[cfg(test)]
mod tests;

fn agents(value: &Value) -> bool {
    let mut names = BTreeSet::new();
    value.as_array().is_some_and(|rows| {
        (1..=5).contains(&rows.len())
            && rows.iter().all(|row| {
                let name = row["agent"].as_str();
                fields(row, &["agent", "state", "chatProgram"])
                    && matches!(
                        name,
                        Some("codex" | "claude" | "copilot" | "opencode" | "opencode2")
                    )
                    && names.insert(name)
                    && matches!(
                        (row["state"].as_str(), row["chatProgram"].as_str()),
                        (Some("available"), Some("available"))
                            | (Some("unknown"), Some("missing" | "unknown"))
                    )
            })
    })
}

impl Feed {
    pub(super) fn of(topic: &Topic) -> Result<Option<Self>> {
        Ok(match topic {
            Topic::Completions { session } => {
                ensure!(
                    session.is_none_or(|id| !id.is_nil()),
                    "Choose a nonzero conversation UUID"
                );
                Some(Self::Completions(*session))
            }
            Topic::Availability => Some(Self::Availability),
            _ => None,
        })
    }

    pub(super) fn validate(&self, event: &Value, revision: u64) -> Result<()> {
        let valid = match self {
            Self::Completions(_) if revision == 0 => {
                event["type"] == "ready" && fields(event, &["type", "subscriptionId", "revision"])
            }
            Self::Completions(selected) => {
                event["type"] == "completion"
                    && fields(event, &["type", "subscriptionId", "revision", "completion"])
                    && completion(&event["completion"], *selected)
            }
            Self::Availability => {
                event["type"] == "availability"
                    && fields(event, &["type", "subscriptionId", "revision", "agents"])
                    && agents(&event["agents"])
            }
        };
        ensure!(
            valid && uuid(&event["subscriptionId"]).is_some() && event["revision"] == revision,
            "Invalid agent watch response"
        );
        Ok(())
    }
}
