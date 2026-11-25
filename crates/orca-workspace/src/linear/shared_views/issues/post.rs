use super::{Account, DOCUMENT, IssueWriteTarget, Store, Value, invalid, io, json};
use crate::linear::{Linear, check_body, comment_result};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct CommentWrite<'a> {
    pub issue: &'a str,
    pub body: &'a str,
    pub parent: Option<&'a str>,
    pub write_id: Uuid,
}

impl Account {
    pub fn post_comment(&self, store: &Store, write: CommentWrite<'_>) -> io::Result<Value> {
        self.post_selected_comment(store, write, IssueWriteTarget::Id(write.issue), || Ok(None))
    }

    pub fn post_selected_comment(
        &self,
        store: &Store,
        write: CommentWrite<'_>,
        target: IssueWriteTarget<'_>,
        hold: impl FnOnce() -> io::Result<Option<std::fs::File>>,
    ) -> io::Result<Value> {
        check_body(write.body)?;
        let write_id = write.write_id.to_string();
        if write.write_id.get_version_num() != 4 || write.parent == Some(&write_id) {
            return Err(invalid("Expected a new version 4 comment ID"));
        }
        self.with_client(store, |client| {
            let mut ids = vec![write_id.as_str()];
            ids.extend(write.parent);
            let first = self.read_comment_target(client, target.lookup(), &target, &ids)?;
            let issue = first["id"].as_str().unwrap();
            let fresh;
            let state = if matches!(target, IssueWriteTarget::Current { .. }) {
                fresh = self.read_comment_target(client, issue, &target, &ids)?;
                if fresh["id"] != issue {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                &fresh
            } else {
                &first
            };
            let write = CommentWrite { issue, ..write };
            let comments = state["comments"]["nodes"].as_array().unwrap();
            let parent = write.parent.map(|id| thread_root(comments, write.issue, id)).transpose()?;
            if parent == Some(write_id.as_str()) {
                return Err(invalid("A comment cannot be its own thread root"));
            }
            let write = CommentWrite { parent, ..write };
            let existing = comments.iter().find(|v| v["id"] == write_id);
            let _selection = hold()?;
            let (comment, deduplicated) = if let Some(record) = existing {
                (write.confirm(record, &self.viewer)?, true)
            } else {
                let mut input = json!({"issueId":write.issue, "body":write.body, "id":write_id});
                if let Some(id) = parent {
                    input["parentId"] = id.into();
                }
                self.check(store)?;
                let created = client.request(DOCUMENT, "CreatePinnedIssueComment", json!({"input":input}))
                    .and_then(|v| comment_result(v["commentCreate"].clone()))
                    .and_then(|v| write.confirm(&v, &self.viewer));
                match created {
                    Ok(v) => (v, false),
                    Err(_) => {
                        // A dropped response may follow a committed comment. Re-read the same UUID.
                        let after = self.read_comment_target(client, write.issue, &target, &[&write_id])?;
                        if after["id"] != write.issue {
                            return Err(io::ErrorKind::PermissionDenied.into());
                        }
                        let record = after["comments"]["nodes"].get(0)
                            .ok_or_else(|| io::Error::other("Linear comment write could not be confirmed"))?;
                        (write.confirm(record, &self.viewer)?, true)
                    }
                }
            };
            let result = json!({
                "comment":comment, "issue":{"id":write.issue,"identifier":state["identifier"],"url":state["url"]},
                "meta":{"workspaceId":self.workspace,"bodyChars":write.body.encode_utf16().count(),"writeId":write_id,"deduplicated":deduplicated}
            });
            if client.authorization.to_str().is_ok_and(|token| {
                [&result["issue"]["identifier"], &result["issue"]["url"], &result["comment"]["url"]]
                    .iter().any(|value| value.as_str().is_some_and(|s| s.contains(token)))
            }) {
                return Err(invalid("Unexpected credential in Linear reply"));
            }
            Ok(result)
        })
    }

    pub(super) fn comment_target(
        &self,
        client: &Linear,
        issue: &str,
        ids: &[&str],
    ) -> io::Result<Value> {
        self.read_comment_target(client, issue, &IssueWriteTarget::Id(issue), ids)
    }

    fn read_comment_target(
        &self,
        client: &Linear,
        selector: &str,
        target: &IssueWriteTarget<'_>,
        ids: &[&str],
    ) -> io::Result<Value> {
        let query = json!({"id":selector,"filter":{"id":{"in":ids}}});
        let data = client.request(DOCUMENT, "CommentWriteTarget", query)?;
        let org = self.organization(&data)?;
        let row = &data["issue"];
        if !target.permits(&self.name, org, row)
            || !row["identifier"].is_string()
            || !row["url"].is_string()
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut found = std::collections::BTreeSet::new();
        let nodes = row["comments"]["nodes"]
            .as_array()
            .ok_or_else(|| invalid("Missing comment list"))?;
        if row["comments"]["pageInfo"]["hasNextPage"] != false
            || nodes.len() > ids.len()
            || nodes.iter().any(|v| {
                v["issue"]["id"] != row["id"]
                    || v["id"]
                        .as_str()
                        .is_none_or(|id| !ids.contains(&id) || !found.insert(id))
            })
        {
            return Err(invalid("Invalid Linear comment selection"));
        }
        Ok(row.clone())
    }
}

fn thread_root<'a>(comments: &'a [Value], issue: &str, id: &'a str) -> io::Result<&'a str> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let row = comments
        .iter()
        .find(|v| v["id"] == id && v["issue"]["id"] == issue)
        .ok_or_else(denied)?;
    let parent = row.get("parent").ok_or_else(denied)?;
    if parent.is_null() {
        return Ok(id);
    }
    if parent["issue"]["id"] != issue || parent.get("parent") != Some(&Value::Null) {
        return Err(denied());
    }
    parent["id"]
        .as_str()
        .filter(|root| super::super::uuid(root) && *root != id)
        .ok_or_else(denied)
}

impl CommentWrite<'_> {
    fn confirm(&self, record: &Value, viewer: &str) -> io::Result<Value> {
        let id = self.write_id.to_string();
        if record["id"] != id
            || record["body"] != self.body
            || record["issue"]["id"] != self.issue
            || record.get("parent").is_none_or(|parent| match self.parent {
                None => !parent.is_null(),
                Some(id) => parent["id"] != id,
            })
            || !record["url"].is_string()
            || record["user"]["id"] != viewer
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(json!({"id":id,"parentId":self.parent,"url":record["url"].as_str()}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replies_resolve_the_root_of_the_same_issue() {
        let id = "49d999ba-add3-4674-b59d-64d331e33d91";
        let nested = |issue: &str| json!({"id":"reply","issue":{"id":"one"},"parent":{"id":id,"issue":{"id":issue},"parent":null}});
        assert_eq!(thread_root(&[nested("one")], "one", "reply").unwrap(), id);
        assert!(thread_root(&[nested("other")], "one", "reply").is_err());
        assert!(thread_root(&[], "one", "reply").is_err());
    }
    #[test]
    fn existing_comment_must_match_owner_issue_parent_and_body() {
        let id = Uuid::new_v4();
        let write = CommentWrite {
            issue: "issue",
            body: "original",
            parent: Some("parent"),
            write_id: id,
        };
        let row = json!({"id":id,"issue":{"id":"issue"},"body":"original","parent":{"id":"parent"},"user":{"id":"viewer"},"url":"url","extra":"private"});
        assert_eq!(
            write.confirm(&row, "viewer").unwrap(),
            json!({"id":id,"url":"url","parentId":"parent"})
        );
        for (path, replacement) in [
            ("/id", "diff"),
            ("/issue/id", "other"),
            ("/body", "edited"),
            ("/parent/id", "other"),
            ("/user/id", "other"),
        ] {
            let mut altered = row.clone();
            *altered.pointer_mut(path).unwrap() = replacement.into();
            assert!(write.confirm(&altered, "viewer").is_err());
        }
    }
}
