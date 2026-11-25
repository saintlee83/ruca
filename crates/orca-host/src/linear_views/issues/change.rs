use super::{DENIED, Fault, Grants, INVALID, Store, Value, bounded, io};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    comment_id: Uuid,
    workspace_id: Option<String>,
    body: Option<String>,
}

impl Grants {
    pub(crate) fn change_comment(
        &self,
        store: &Store,
        edit: bool,
        params: Value,
    ) -> Result<Value, Fault> {
        let approved = if edit {
            &self.comment_edits
        } else {
            &self.comment_deletions
        };
        if approved.is_empty() {
            return Err(DENIED);
        }
        if edit != params.get("body").is_some() {
            return Err(INVALID);
        }
        let request: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let body = request.body.as_deref();
        if edit != body.is_some()
            || body.is_some_and(|s| {
                s.trim().is_empty()
                    || s.contains('\0')
                    || s.len() > 65536
                    || s.encode_utf16().count() > 65000
            })
        {
            return Err(INVALID);
        }
        let id = request.comment_id.to_string();
        let names = approved
            .keys()
            .filter(|(_, comment)| comment == &id)
            .map(|(name, _)| name.clone())
            .collect();
        let account = self.account(store, &names, request.workspace_id.as_deref())?;
        let issue = approved
            .get(&(account.name.clone(), id.clone()))
            .ok_or(DENIED)?;
        let _permit = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        match account.change_comment(store, issue, &id, body) {
            Ok(value) => bounded(value),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err((
                "linear_comment_not_found",
                "Could not find the approved Linear comment",
            )),
            Err(_) => Err((
                "linear_write_unconfirmed",
                "Could not confirm the Linear comment change. Check the issue before retrying.",
            )),
        }
    }
}
