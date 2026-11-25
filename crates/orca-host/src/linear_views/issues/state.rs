use super::{DENIED, Fault, Grants, INVALID, Store, Value, bounded, io};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    input: Uuid,
    workspace_id: Option<String>,
    to: String,
    current: Option<bool>,
    context: Option<Value>,
}

impl Grants {
    pub(crate) fn set_issue_state(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if self.state_writes.is_empty() {
            return Err(DENIED);
        }
        let request: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        if request.current == Some(true)
            || request
                .context
                .is_some_and(|v| !v.as_object().is_some_and(|c| c.is_empty()))
        {
            return Err(DENIED);
        }
        let to = request.to.trim();
        if to.is_empty() || to.len() > 255 || to.chars().any(char::is_control) {
            return Err(INVALID);
        }
        let issue = request.input.to_string();
        let names = self
            .state_writes
            .iter()
            .filter(|(_, id)| *id == issue)
            .map(|(name, _)| name.clone())
            .collect();
        let account = self.account(store, &names, request.workspace_id.as_deref())?;
        let _permit = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        match account.set_issue_state(store, &issue, to) {
            Ok(result) => bounded(result),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err((
                "linear_invalid_state",
                "No workflow state on the issue's team matched the requested state",
            )),
            Err(_) => Err((
                "linear_write_unconfirmed",
                "Could not confirm the workflow state. Check the issue before retrying.",
            )),
        }
    }
}
