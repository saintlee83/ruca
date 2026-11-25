use super::{DENIED, Fault, Grants, INVALID, Store, Value, bounded, io, json};
use orca_workspace::linear::shared_views::CommentWrite;
use serde::Deserialize;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    issue_id: Option<Uuid>,
    input: Option<Uuid>,
    workspace_id: Option<String>,
    body: String,
    write_id: Option<Uuid>,
    reply_to: Option<Uuid>,
    current: Option<bool>,
    context: Option<Value>,
    caller_session_id: Option<String>,
}

impl Grants {
    pub(crate) fn post_comment(
        &self,
        store: &Store,
        method: &str,
        params: Value,
    ) -> Result<Value, Fault> {
        if !self.can_post_comments() {
            return Err(DENIED);
        }
        let p: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let simple = method == "linear.addIssueComment";
        if p.caller_session_id.is_some()
            || p.current == Some(true)
            || p.context
                .as_ref()
                .is_some_and(|v| !v.as_object().is_some_and(|o| o.is_empty()))
        {
            return Err(DENIED);
        }
        if simple != p.issue_id.is_some()
            || simple == p.input.is_some()
            || simple
                && (p.write_id.is_some()
                    || p.reply_to.is_some()
                    || p.current.is_some()
                    || p.context.is_some())
        {
            return Err(INVALID);
        }
        let body = if simple { p.body.trim() } else { &p.body };
        if body.trim().is_empty()
            || body.contains('\0')
            || body.len() > 65536
            || body.encode_utf16().count() > 65000
        {
            return Err(INVALID);
        }
        let issue = p.issue_id.or(p.input).ok_or(INVALID)?.to_string();
        let names: BTreeSet<_> = self
            .comment_writes
            .iter()
            .filter(|(_, id)| id == &issue)
            .map(|(name, _)| name.clone())
            .collect();
        let account = self.account(store, &names, p.workspace_id.as_deref())?;
        let write_id = p.write_id.unwrap_or_else(Uuid::new_v4);
        if write_id.get_version_num() != 4 || p.reply_to == Some(write_id) {
            return Err(INVALID);
        }
        let parent = p.reply_to.map(|id| id.to_string());
        let _permit = self
            .slots
            .try_acquire()
            .map_err(|_| ("busy", "Linear requests are currently busy"))?;
        match account.post_comment(
            store,
            CommentWrite {
                issue: &issue,
                body,
                parent: parent.as_deref(),
                write_id,
            },
        ) {
            Ok(info) if simple => bounded(
                json!({"ok":true,"id":info["comment"]["id"],"url":info["comment"]["url"],"parentId":null}),
            ),
            Ok(info) => bounded(info),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(DENIED),
            Err(_) if simple => Ok(
                json!({"ok":false,"error":"Could not confirm the Linear comment. Check the issue before submitting again."}),
            ),
            Err(_) => Err((
                "linear_write_unconfirmed",
                "Could not confirm the Linear comment. Check the issue or retry with the same write ID.",
            )),
        }
    }
}
