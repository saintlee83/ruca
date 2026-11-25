use super::{Value, graph_operation, invalid, io, node_id, repository, variables};
use serde_json::json;

const AUTHORITY: &str = "query RucaIssueTypeAuthority($owner:String!,$repo:String!){viewer{id} repository(owner:$owner,name:$repo){id nameWithOwner}}";
const STATE: &str = "query RucaIssueTypeState($owner:String!,$repo:String!,$number:Int!){viewer{id} repository(owner:$owner,name:$repo){id nameWithOwner issue(number:$number){id number viewerCanType repository{id} issueType{id}}}}";

/// Immutable GitHub repository and viewer selected when the owner enables paired issue type edits.
pub struct Authority {
    repo: String,
    viewer: String,
}
impl Authority {
    pub(crate) fn pin(base: &str, slug: &str, token: Option<&str>) -> io::Result<Self> {
        let data = graph_operation(
            base,
            AUTHORITY,
            Some("RucaIssueTypeAuthority"),
            variables(slug)?,
            token,
        )?;
        let repo = repository(&data, slug)?["id"].as_str().unwrap().to_owned();
        let viewer = data["viewer"]["id"]
            .as_str()
            .filter(|id| node_id(id))
            .ok_or_else(|| invalid("Cannot identify the selected GitHub user"))?
            .to_owned();
        Ok(Self { repo, viewer })
    }
    pub(super) fn verify_scope(&self, data: &Value) -> io::Result<()> {
        if data["viewer"]["id"] != self.viewer || data["repository"]["id"] != self.repo {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Selected GitHub user or repository changed",
            ));
        }
        Ok(())
    }
    pub(super) fn state(
        &self,
        base: &str,
        slug: &str,
        token: Option<&str>,
        number: u32,
        id: &str,
    ) -> io::Result<Option<String>> {
        let mut vars = variables(slug)?;
        vars["number"] = json!(number);
        let data = graph_operation(base, STATE, Some("RucaIssueTypeState"), vars, token)?;
        self.verify_scope(&data)?;
        let issue = &repository(&data, slug)?["issue"];
        if issue["id"] != id
            || issue["number"] != number
            || issue["repository"]["id"] != self.repo
            || issue["viewerCanType"] != true
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub issue or its edit permissions changed",
            ));
        }
        current_type(issue)
    }
}

pub(super) fn current_type(issue: &Value) -> io::Result<Option<String>> {
    match issue.get("issueType") {
        Some(Value::Null) => Ok(None),
        Some(value) if value["id"].as_str().is_some_and(node_id) => {
            Ok(value["id"].as_str().map(str::to_owned))
        }
        _ => Err(invalid("GitHub did not identify the current issue type")),
    }
}
