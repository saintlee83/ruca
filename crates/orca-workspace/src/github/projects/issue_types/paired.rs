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

fn graph_failure(error: &io::Error) -> Option<&crate::github::manage::GraphFailure> {
    error.get_ref()?.downcast_ref()
}

fn http_status(error: &io::Error) -> Option<u16> {
    error
        .get_ref()?
        .downcast_ref::<crate::github::HttpFailure>()
        .map(|status| status.0)
}

pub(in crate::github) fn ambiguous(error: &io::Error) -> bool {
    if let Some(status) = http_status(error) {
        return status >= 500;
    }
    if graph_failure(error).is_some() {
        return false;
    }
    !matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
    )
}

/// GitHub Projects runtime failures use vendor-compatible categories and omit raw provider diagnostics.
pub fn runtime_failure(error: io::Error) -> Value {
    use crate::github::manage::GraphFailure;
    let code = http_status(&error);
    let problem = match (code, error.kind()) {
        _ if matches!(graph_failure(&error), Some(GraphFailure::AuthRequired)) => {
            json!({"type":"auth_required", "message":"Sign in to the selected GitHub account."})
        }
        (Some(401), _) => {
            json!({"type":"auth_required", "message":"Sign in to the selected GitHub account."})
        }
        (Some(404), _) | (_, io::ErrorKind::NotFound) => {
            json!({"type":"not_found", "reason":"issue_not_found", "message":"Issue not found."})
        }
        (Some(429), _) => {
            json!({"type":"rate_limited", "message":"GitHub rate-limited the selected account."})
        }
        (_, io::ErrorKind::PermissionDenied) => {
            json!({"type":"scope_missing", "message":"GitHub did not authorize this issue type change for the selected account."})
        }
        _ if matches!(graph_failure(&error), Some(GraphFailure::RateLimited)) => {
            json!({"type":"rate_limited", "message":"GitHub rate-limited the selected account."})
        }
        _ if matches!(graph_failure(&error), Some(GraphFailure::Schema)) => {
            json!({"type":"schema_drift","message":"The selected GitHub instance could not provide the issue type operation."})
        }
        (Some(422), _) | (_, io::ErrorKind::InvalidInput) => {
            json!({"type":"validation_error", "reason":"request_invalid", "message":"Could not verify the issue or its type. Refresh before editing."})
        }
        _ => {
            json!({"type":"network_error", "reason":"request_failed", "message":"Could not confirm the issue type change. Refresh before retrying."})
        }
    };
    json!({"ok":false,"error":problem})
}
