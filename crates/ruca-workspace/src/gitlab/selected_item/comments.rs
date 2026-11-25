//! Publish one visible text note on the verified issue/MR. A POST with no usable
//! receipt must stay uncertain; inspecting the latest note cannot identify its authoring request.
mod inline;
use super::{Binding, GitLab, Method, Resource, Value, invalid, io, json};

pub fn validate_comment(text: &str) -> io::Result<()> {
    validate_text(text, false)
}
pub(super) fn validate_text(text: &str, empty: bool) -> io::Result<()> {
    crate::gitlab::body(text, empty)?;
    // A GitLab quick action in the notes endpoint can mutate issues, branches or access.
    if text.split(['\n', '\r']).any(|line| {
        line.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
            .starts_with('/')
    }) {
        return Err(invalid(
            "This text field does not allow GitLab slash commands",
        ));
    }
    Ok(())
}
fn id(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .filter(|v| (1..=9_007_199_254_740_991).contains(v))
        .ok_or_else(|| invalid("Missing GitLab object identity"))
}
struct NoteTarget {
    project: u64,
    item: u64,
    iid: u64,
    resource: Resource,
}
impl NoteTarget {
    fn receipt(&self, v: &Value, viewer: &Value, text: &str) -> io::Result<Value> {
        let author = &v["author"];
        let created = v["created_at"]
            .as_str()
            .filter(|s| s.len() <= 64 && s.parse::<jiff::Timestamp>().is_ok());
        if v["noteable_type"]
            != match self.resource {
                Resource::Issue => "Issue",
                Resource::MergeRequest => "MergeRequest",
            }
            || v["project_id"] != self.project
            || v["noteable_id"] != self.item
            || (!v["noteable_iid"].is_null() && v["noteable_iid"] != self.iid)
            || v["body"] != text
            || id(&author["id"])? != id(&viewer["id"])?
            || author["username"] != viewer["username"]
            || v["system"] != false
            || v["internal"] == true
            || v["confidential"] == true
            || created.is_none()
        {
            return Err(invalid("Cannot verify the GitLab note receipt"));
        }
        let author_name = super::string(&author["username"], 256)?;
        let avatar = author["avatar_url"].as_str().unwrap_or("");
        if avatar.len() > 4096 || avatar.chars().any(char::is_control) {
            return Err(invalid("Invalid GitLab author avatar"));
        }
        Ok(
            json!({"ok":true,"comment":{"id":id(&v["id"])?,"author":author_name,"authorAvatarUrl":avatar,
            "body":text,"createdAt":created,"url":"","isBot":author["state"]=="bot"}}),
        )
    }
}
impl Binding {
    pub fn add_note(
        &self,
        project: u64,
        r: Resource,
        iid: u64,
        text: &str,
        guard: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        self.0.api.add_verified_note(project, r, iid, text, guard)
    }
}
impl GitLab {
    pub fn owner_add_note(&mut self, r: Resource, selector: &str, text: &str) -> io::Result<Value> {
        validate_comment(text)?;
        let iid = self.iid(r, selector)?;
        let project = self.project_id()?;
        self.base
            .path_segments_mut()
            .unwrap()
            .pop()
            .push(&project.to_string());
        self.add_verified_note(project, r, iid, text, || Ok(()))
    }
    fn add_verified_note(
        &self,
        project: u64,
        r: Resource,
        iid: u64,
        text: &str,
        guard: impl Fn() -> io::Result<()>,
    ) -> io::Result<Value> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        validate_comment(text)?;
        guard()?;
        if self.project_id()? != project {
            return Err(invalid("Selected GitLab project changed"));
        }
        guard()?;
        let viewer = self.test_connection()?;
        id(&viewer["id"])?;
        guard()?;
        let row = self.object(Method::GET, &[r.segment(), &iid.to_string()], None)?;
        self.card(&row, project, r, iid)?;
        let target = NoteTarget {
            project,
            item: id(&row["id"])?,
            iid,
            resource: r,
        };
        guard()?;
        if self.project_id()? != project {
            return Err(invalid("Selected GitLab project changed before posting"));
        }
        guard()?;
        // Leave time for the POST and final identity read within the paired request timeout.
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "GitLab comment preflight expired",
            ));
        }
        // The numeric parent REST route is fixed. Never repeat this POST after a timeout or a bad receipt.
        let note = self.comment(r, &iid.to_string(), text)?;
        let receipt = target.receipt(&note, &viewer, text)?;
        guard()?;
        if self.project_id()? != project {
            return Err(invalid("Selected GitLab project changed after posting"));
        }
        guard()?;
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comment_permission_excludes_quick_actions_even_after_whitespace() {
        for text in [
            "/close",
            "review\n  /assign @reviewer",
            "one\r\t/label ~ready",
        ] {
            assert!(validate_comment(text).is_err());
        }
        assert!(validate_comment("Read /docs before shipping.\n한글").is_ok());
    }
    #[test]
    fn note_receipt_binds_both_parent_ids_the_author_and_exact_text() {
        let target = NoteTarget {
            project: 7,
            item: 44,
            iid: 9,
            resource: Resource::Issue,
        };
        let viewer = json!({"id":3,"username":"me"});
        let row = json!({"id":88,"project_id":7,"noteable_type":"Issue","noteable_id":44,"noteable_iid":9,"author":viewer,
            "system":false,"body":"agreed","created_at":"2026-11-25T01:02:03Z"});
        assert_eq!(
            target.receipt(&row, &viewer, "agreed").unwrap()["comment"]["id"],
            88
        );
        for (k, v) in [
            ("id", json!(0)),
            ("project_id", json!(8)),
            ("noteable_type", json!("MergeRequest")),
            ("noteable_id", json!(45)),
            ("noteable_iid", json!(19)),
            ("body", json!("other")),
            ("internal", json!(true)),
            ("system", json!(true)),
            ("author", json!({"id":5,"username":"me"})),
        ] {
            let mut wrong = row.clone();
            wrong[k] = v;
            assert!(target.receipt(&wrong, &viewer, "agreed").is_err(), "{k}");
        }
    }
}
