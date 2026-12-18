//! Selected profile settings. Never accept shell fragments, environment
//! overrides or an agent permission mode as a picker change.
pub(super) mod quick;
use crate::shares::{DENIED, Fault, INVALID};
use ruca_remote::settings::{self, Change};
use ruca_workspace::Store;
use serde_json::{Value, json};
use std::io;

#[derive(Clone, Copy)]
pub(super) enum AgentAccess {
    None,
    Read,
    Edit,
}
impl AgentAccess {
    pub fn new(read: bool, edit: bool) -> Self {
        if edit {
            Self::Edit
        } else if read {
            Self::Read
        } else {
            Self::None
        }
    }
    pub fn capabilities(self) -> Vec<Value> {
        match self {
            Self::None => vec![],
            Self::Read => vec![json!(settings::READ)],
            Self::Edit => vec![json!(settings::READ), json!(settings::EDIT)],
        }
    }
    pub fn query(self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        if matches!(self, Self::None) {
            return Err(DENIED);
        }
        let settings = match method {
            "settings.getAgentLaunch" => {
                if !params.is_null() && params != json!({}) {
                    return Err(INVALID);
                }
                store.agent_preferences()
            }
            "settings.mutateAgentLaunch" if matches!(self, Self::Edit) => {
                let change: Change = serde_json::from_value(params).map_err(|_| INVALID)?;
                let (revision, default, enable, disable) = match change {
                    Change::Default { revision, agent } => (revision, Some(agent), vec![], vec![]),
                    Change::Availability {
                        revision,
                        agent,
                        enabled: true,
                    } => (revision, None, vec![agent], vec![]),
                    Change::Availability {
                        revision,
                        agent,
                        enabled: false,
                    } => (revision, None, vec![], vec![agent]),
                };
                if revision.len() != 64 || !revision.bytes().all(|v| v.is_ascii_hexdigit()) {
                    return Err(INVALID);
                }
                store.update_agent_preferences_if(
                    Some(&revision),
                    default.as_deref(),
                    &enable,
                    &disable,
                    ruca_terminal::agents::supported,
                )
            }
            _ => return Err(DENIED),
        }
        .map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => (
                "settings_changed",
                "Review the current agent preferences before editing",
            ),
            io::ErrorKind::InvalidInput => INVALID,
            _ => ("settings_unavailable", "Could not access agent preferences"),
        })?;
        Ok(
            json!({"settings":settings,"revision":settings.revision(),"writable":matches!(self,Self::Edit)}),
        )
    }
}
