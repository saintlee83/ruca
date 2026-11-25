use super::{Account, DOCUMENT, Store, Value, invalid, io, json};
use crate::linear::{Linear, check_body, comment_result};
use uuid::Uuid;

pub struct CommentWrite<'a> {
    pub issue: &'a str,
    pub body: &'a str,
    pub parent: Option<&'a str>,
    pub write_id: Uuid,
}

impl Account {
    pub fn post_comment(&self, store: &Store, write: CommentWrite<'_>) -> io::Result<Value> {
        check_body(write.body)?;
        let write_id = write.write_id.to_string();
        if write.write_id.get_version_num() != 4 || write.parent == Some(&write_id) {
            return Err(invalid("Expected a new version 4 comment ID"));
        }
        self.with_client(store, |client| {
            let mut ids=vec![write_id.as_str()];
            ids.extend(write.parent);
            let query=json!({"id":write.issue,"filter":{"id":{"in":ids}}});
            let state=self.comment_target(client,&query,write.issue)?;
            let records=state["comments"]["nodes"].as_array().ok_or_else(||invalid("Missing comment list"))?;
            if write.parent.is_some_and(|id| !records.iter().any(|v|v["id"]==id && v["issue"]["id"]==write.issue)) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let existing = records.iter().find(|v|v["id"]==write_id);
            let (comment,deduplicated)=if let Some(record)=existing {
                (write.confirm(record,&self.viewer)?,true)
            } else {
                let mut input=json!({"issueId":write.issue,"body":write.body,"id":write_id});
                if let Some(id)=write.parent {input["parentId"]=id.into();}
                self.check(store)?;
                let created=client.request(DOCUMENT,"CreatePinnedIssueComment",json!({"input":input}))
                    .and_then(|v|comment_result(v["commentCreate"].clone()))
                    .and_then(|v|write.confirm(&v,&self.viewer));
                match created {
                    Ok(v)=>(v,false),
                    Err(_)=>{
                        // A dropped response may follow a committed comment. Re-read the same UUID.
                        let after=self.comment_target(client,&query,write.issue)?;
                        let record=after["comments"]["nodes"].as_array().and_then(|rows|rows.iter().find(|v|v["id"]==write_id))
                            .ok_or_else(||io::Error::other("Linear comment write could not be confirmed"))?;
                        (write.confirm(record,&self.viewer)?,true)
                    }
                }
            };
            Ok(json!({"comment":comment,"issue":{"id":write.issue,"identifier":state["identifier"],"url":state["url"]},
                "meta":{"workspaceId":self.workspace,"bodyChars":write.body.encode_utf16().count(),"writeId":write_id,"deduplicated":deduplicated}}))
        })
    }

    fn comment_target(&self, client: &Linear, query: &Value, issue: &str) -> io::Result<Value> {
        let data = client.request(DOCUMENT, "CommentWriteTarget", query.clone())?;
        self.organization(&data)?;
        let row = &data["issue"];
        if row["id"] != issue || !row["identifier"].is_string() || !row["url"].is_string() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if row["comments"]["pageInfo"]["hasNextPage"] != false
            || row["comments"]["nodes"]
                .as_array()
                .is_none_or(|rows| rows.len() > 2)
        {
            return Err(invalid("Incomplete Linear comment selection"));
        }
        Ok(row.clone())
    }
}

impl CommentWrite<'_> {
    fn confirm(&self, record: &Value, viewer: &str) -> io::Result<Value> {
        let id = self.write_id.to_string();
        if record["id"] != id
            || record["body"] != self.body
            || record["issue"]["id"] != self.issue
            || record["parent"]["id"].as_str() != self.parent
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
