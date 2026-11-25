use super::{DENIED, Fault, Grants, INVALID, Store, Value, bounded, io};
use crate::linear_context;
use orca_workspace::linear::shared_views::Account;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    input: Option<Uuid>,
    workspace_id: Option<String>,
    to: String,
    current: Option<bool>,
    context: Option<Value>,
}

impl Grants {
    pub(super) fn context_write_account(
        &self,
        store: &Store,
        link: &orca_workspace::references::CurrentLinearIssue,
        workspace: Option<&str>,
        grants: &std::collections::BTreeSet<(String, String)>,
    ) -> Result<&Account, Fault> {
        let mut matched = None;
        for account in &self.accounts {
            if !grants.iter().any(|(name, _)| name == &account.name) {
                continue;
            }
            let identity = match account.connection_status(store, false) {
                Ok(identity) => identity,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
                Err(_) => return Err(DENIED),
            };
            if identity["organizationUrlKey"]
                .as_str()
                .is_some_and(|slug| slug.eq_ignore_ascii_case(&link.organization_url_key))
            {
                if matched.is_some() {
                    return Err(DENIED);
                }
                matched = Some(account);
            }
        }
        let account = matched.ok_or(DENIED)?;
        if workspace.is_some_and(|id| id != account.workspace)
            || link
                .workspace_id
                .is_some_and(|id| id.to_string() != account.workspace)
        {
            return Err(DENIED);
        }
        Ok(account)
    }

    pub(crate) fn set_issue_state(
        &self,
        store: &Store,
        contexts: &linear_context::Grants,
        params: Value,
    ) -> Result<Value, Fault> {
        if self.state_writes.is_empty() {
            return Err(DENIED);
        }
        let request: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let to = request.to.trim();
        if to.is_empty() || to.len() > 255 || to.chars().any(char::is_control) {
            return Err(INVALID);
        }

        let result = if request.current == Some(true) {
            if request.input.is_some() {
                return Err(INVALID);
            }
            let params = request.context.as_ref().ok_or(INVALID)?;
            let selected = contexts.write_selection(store, params)?;
            let account = self.context_write_account(
                store,
                &selected.issue,
                request.workspace_id.as_deref(),
                &self.state_writes,
            )?;
            let _permit = self
                .slots
                .try_acquire()
                .map_err(|_| ("busy", "Linear requests are currently busy"))?;
            account.set_linked_issue_state(store, &selected.issue, &self.state_writes, to, || {
                contexts.hold_selection(store, params, &selected)
            })
        } else {
            if request
                .context
                .is_some_and(|v| !v.as_object().is_some_and(|c| c.is_empty()))
            {
                return Err(DENIED);
            }
            let issue = request.input.ok_or(INVALID)?.to_string();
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
            account.set_issue_state(store, &issue, to)
        };
        match result {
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
