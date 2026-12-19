//! Profile-wide policy is separate from the right to read or control individual PTYs.
use super::{DENIED, Fault, INVALID, Sessions, Store, UNAVAILABLE};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) struct Grant {
    instance: String,
    editable: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Update {
    daemon_nonce: String,
    max_terminals: u16,
}

const CHANGED: Fault = (
    "terminal_limit_changed",
    "Read the current terminal limit before changing it",
);

impl Grant {
    pub(crate) fn new(editable: bool) -> Self {
        Self {
            instance: format!("{}:", Uuid::new_v4()),
            editable,
        }
    }
    pub(crate) fn capabilities(&self) -> Vec<Value> {
        let mut caps = vec![json!("ruca.terminal.limit.v1")];
        if self.editable {
            caps.push(json!("ruca.terminal.setLimit.v1"));
        }
        caps
    }
    pub(crate) fn query(&self, store: &Store, method: &str, params: Value) -> Result<Value, Fault> {
        let update = match method {
            "terminalDaemon.limit"
                if params.is_null() || params.as_object().is_some_and(|p| p.is_empty()) =>
            {
                None
            }
            "terminalDaemon.setLimit" if !self.editable => return Err(DENIED),
            "terminalDaemon.setLimit" if params.is_object() => {
                Some(serde_json::from_value::<Update>(params).map_err(|_| INVALID)?)
            }
            _ => return Err(INVALID),
        };
        let expected = update
            .as_ref()
            .map(|u| u.daemon_nonce.strip_prefix(&self.instance).ok_or(CHANGED))
            .transpose()?;
        let sessions = Sessions::at(store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        let (cap, version) = sessions
            .capacity_versioned(update.as_ref().map(|u| Some(u.max_terminals)), expected)
            .map_err(|err| match err.kind() {
                std::io::ErrorKind::AlreadyExists => CHANGED,
                std::io::ErrorKind::InvalidInput => INVALID,
                _ => UNAVAILABLE,
            })?;
        // Do not expose lost session UUIDs outside their selected worktrees.
        Ok(json!({
            "maxTerminals":cap.max_terminals,"available":cap.available,
            "terminalsInUse":cap.starting+cap.running,"starting":cap.starting,"running":cap.running,
            "lostCount":cap.lost.len(),"source":if cap.max_terminals.is_some(){"saved"}else{"default"},
            "systemPtyLimit":null,"editable":self.editable,"daemonNonce":format!("{}{version}",self.instance)
        }))
    }
}
