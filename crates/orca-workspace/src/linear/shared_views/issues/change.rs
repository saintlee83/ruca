use super::{Account, DOCUMENT, Store, Value, invalid, io, json, uuid};
use crate::linear::{check_body, comment_result};

impl Account {
    /// Edit or remove one approved comment by the bound viewer on the selected issue.
    pub fn change_comment(
        &self,
        store: &Store,
        issue: &str,
        id: &str,
        body: Option<&str>,
    ) -> io::Result<Value> {
        if !uuid(issue) || !uuid(id) {
            return Err(invalid("Expected an issue UUID and a comment UUID"));
        }
        if let Some(text) = body {
            check_body(text)?;
        }
        self.with_client(store, |client| {
            let state = self.comment_target(client, issue, &[id])?;
            let old = state["comments"]["nodes"]
                .get(0)
                .ok_or(io::ErrorKind::NotFound)?;
            if old["user"]["id"] != self.viewer {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let parent = match old.get("parent") {
                Some(Value::Null) => None,
                Some(p) if p["issue"]["id"] == issue => Some(
                    p["id"]
                        .as_str()
                        .filter(|s| uuid(s))
                        .ok_or_else(|| invalid("Invalid Linear thread root"))?,
                ),
                _ => return Err(invalid("Invalid Linear comment parent")),
            };
            let issue_ref =
                json!({"id":issue, "identifier":state["identifier"], "url":state["url"]});
            let mut comment = json!({"id":id,"parentId":parent});
            let mut meta = json!({"workspaceId":self.workspace});
            self.check(store)?;
            if let Some(text) = body {
                let matches = |row: &Value| {
                    row["id"] == id
                        && row["issue"]["id"] == issue
                        && row["user"]["id"] == self.viewer
                        && row["body"] == text
                        && match parent {
                            Some(p) => row["parent"]["id"] == p,
                            None => row.get("parent") == Some(&Value::Null),
                        }
                };
                let confirmed = if matches(old) {
                    old.clone()
                } else {
                    let response = client
                        .request(
                            DOCUMENT,
                            "EditPinnedIssueComment",
                            json!({"id":id, "input":{"body":text}}),
                        )
                        .and_then(|v| comment_result(v["commentUpdate"].clone()));
                    match response {
                        Ok(row) if matches(&row) => row,
                        _ => {
                            let after = self.comment_target(client, issue, &[id])?;
                            after["comments"]["nodes"]
                                .get(0)
                                .filter(|r| matches(r))
                                .cloned()
                                .ok_or_else(|| {
                                    io::Error::other("Could not confirm the Linear comment edit")
                                })?
                        }
                    }
                };
                comment["url"] = confirmed["url"].as_str().into();
                meta["bodyChars"] = text.encode_utf16().count().into();
            } else if client
                .delete_verified("DeleteComment", "commentDelete", id)
                .is_err()
            {
                let after = self.comment_target(client, issue, &[id])?;
                if after["comments"]["nodes"].get(0).is_some() {
                    return Err(io::Error::other(
                        "Could not confirm the Linear comment deletion",
                    ));
                }
            }
            if client.authorization.to_str().is_ok_and(|token| {
                [&issue_ref["identifier"], &issue_ref["url"], &comment["url"]]
                    .iter()
                    .any(|v| v.as_str().is_some_and(|s| s.contains(token)))
            }) {
                return Err(invalid("Unexpected credential in Linear reply"));
            }
            Ok(json!({"comment":comment,"issue":issue_ref,"meta":meta}))
        })
    }
}
