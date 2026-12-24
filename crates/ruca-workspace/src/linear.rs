mod manage;
pub mod shared_views;
use crate::{api, invalid};
pub use manage::{IssueFields, Relation, ViewModel};
use reqwest::{
    blocking::Client,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde_json::{Value, json};
use std::{io, path::Path};

const DOCUMENTS: &str = include_str!("linear.graphql");

#[derive(Clone, Copy)]
pub enum TeamView {
    Members,
    Labels,
    States,
}

pub enum Filter {
    Assigned,
    Created,
    All,
    Completed,
    Open,
}

pub struct Linear {
    endpoint: String,
    client: Client,
    authorization: HeaderValue,
}
impl Linear {
    pub fn from_env() -> io::Result<Self> {
        Self::for_path(Path::new("."))
    }
    pub fn for_path(path: &Path) -> io::Result<Self> {
        let token =
            crate::accounts::token(crate::accounts::Service::Linear, path, &["LINEAR_API_KEY"])?
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Set LINEAR_API_KEY for this account",
                    )
                })?;
        Self::new(&token)
    }
    fn new(token: &str) -> io::Result<Self> {
        if token.trim().is_empty() {
            return Err(invalid("Empty Linear API key"));
        }
        let mut authorization =
            HeaderValue::from_str(token).map_err(|_| invalid("Invalid Linear API key"))?;
        authorization.set_sensitive(true);
        Ok(Self {
            endpoint: "https://api.linear.app/graphql".into(),
            client: api::client()?,
            authorization,
        })
    }
    fn query(&self, operation: &str, variables: Value, field: &str) -> io::Result<Value> {
        self.request(DOCUMENTS, operation, variables)?
            .get_mut(field)
            .filter(|v| !v.is_null())
            .map(Value::take)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Linear did not return the requested resource",
                )
            })
    }
    fn request(&self, documents: &str, operation: &str, variables: Value) -> io::Result<Value> {
        let mut request = self.client.post(&self.endpoint);
        if operation == "IssueDiscussion" {
            request = request.header("public-file-urls-expire-in", "3600");
        }
        let response = request
            .header(AUTHORIZATION, self.authorization.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(
                &json!({"query":documents,"operationName":operation,"variables":variables}),
            )?)
            .send()
            .map_err(io::Error::other)?;
        let status = response.status();
        // A rate limit, an expired key and refused input all explain themselves in the body.
        let mut reply: Value = match api::read_json(response) {
            Err(_) if !status.is_success() => Value::Null,
            reply => reply?,
        };
        let refused = |text: String| {
            let expired = status.as_u16() == 401
                || reply["errors"][0]["extensions"]["code"] == "AUTHENTICATION_ERROR";
            let kind = if expired {
                io::ErrorKind::PermissionDenied
            } else {
                io::ErrorKind::Other
            };
            io::Error::new(kind, text)
        };
        if !status.is_success() && !reply["errors"][0]["message"].is_string() {
            return Err(refused(format!("Linear returned HTTP {}", status.as_u16())));
        }
        if reply
            .get("errors")
            .is_some_and(|e| e.as_array().is_none_or(|a| !a.is_empty()))
        {
            let message = reply["errors"][0]["message"]
                .as_str()
                .unwrap_or("GraphQL request failed");
            return Err(refused(format!(
                "Linear: {}",
                message.chars().take(300).collect::<String>()
            )));
        }
        reply
            .get_mut("data")
            .filter(|v| v.is_object())
            .map(Value::take)
            .ok_or_else(|| invalid("Missing Linear response data"))
    }
    pub fn issue(&self, id: &str, comments: bool) -> io::Result<Value> {
        self.query(
            "Issue",
            json!({"id":issue_id(id)?,"comments":comments}),
            "issue",
        )
    }
    pub fn list(
        &self,
        which: Filter,
        team: Option<&str>,
        limit: u32,
        after: Option<&str>,
    ) -> io::Result<Value> {
        let mut filter = json!({});
        if let Some(key) = team {
            filter["team"] = team_filter(key);
        }
        match which {
            Filter::Assigned | Filter::Created => {
                let viewer = self.query("Viewer", json!({}), "viewer")?;
                let viewer = viewer["id"]
                    .as_str()
                    .filter(|id| uuid(id))
                    .ok_or_else(|| invalid("Invalid Linear viewer ID"))?;
                let key = if matches!(which, Filter::Assigned) {
                    "assignee"
                } else {
                    "creator"
                };
                filter[key] = json!({"id":{"eq":viewer}});
            }
            Filter::Completed => filter["state"] = json!({"type":{"eq":"completed"}}),
            Filter::Open => filter["state"] = json!({"type":{"nin":["completed","canceled"]}}),
            Filter::All => {}
        }
        self.query(
            "Issues",
            json!({"first":limit,"after":after,"filter":filter}),
            "issues",
        )
    }
    pub fn search(&self, term: &str, limit: u32, after: Option<&str>) -> io::Result<Value> {
        if term.trim().is_empty() || term.len() > 4096 {
            return Err(invalid("A search query of 1 to 4096 bytes is required"));
        }
        self.query(
            "Search",
            json!({"term":term,"first":limit,"after":after}),
            "searchIssues",
        )
    }
    pub fn teams(&self, limit: u32, after: Option<&str>) -> io::Result<Value> {
        self.query("Teams", json!({"first":limit,"after":after}), "teams")
    }
    pub fn projects(
        &self,
        term: Option<&str>,
        team: Option<&str>,
        limit: u32,
        after: Option<&str>,
    ) -> io::Result<Value> {
        let mut filter = json!({});
        if let Some(term) = term {
            filter["name"] = json!({"containsIgnoreCase":term});
        }
        if let Some(team) = team {
            filter["accessibleTeams"] = json!({"some":team_filter(team)});
        }
        self.query(
            "Projects",
            json!({"filter":filter,"first":limit,"after":after}),
            "projects",
        )
    }
    pub fn team_view(
        &self,
        team: &str,
        view: TeamView,
        limit: u32,
        after: Option<&str>,
    ) -> io::Result<Value> {
        let (field, operation) = match view {
            TeamView::Members => ("members", "TeamMembers"),
            TeamView::Labels => ("labels", "TeamLabels"),
            TeamView::States => ("states", "TeamStates"),
        };
        let filter = if uuid(team) {
            json!({"id":{"eq":team}})
        } else {
            json!({"key":{"eqIgnoreCase":team}})
        };
        let r = self.query(
            operation,
            json!({"filter":filter,"first":limit,"after":after}),
            "teams",
        )?;
        let nodes = r["nodes"]
            .as_array()
            .ok_or_else(|| invalid("Invalid Linear team list"))?;
        let [one] = nodes.as_slice() else {
            return Err(invalid("Team selector must resolve to exactly one team"));
        };
        one.get(field)
            .cloned()
            .filter(Value::is_object)
            .ok_or_else(|| invalid("Invalid Linear team results"))
    }
    pub fn set_status(&self, id: &str, state: &str) -> io::Result<Value> {
        if state.trim().is_empty() {
            return Err(invalid("Expected a Linear state name or UUID"));
        }
        let target = self.query("Target", json!({"id":issue_id(id)?}), "issue")?;
        let issue = target["id"]
            .as_str()
            .filter(|s| uuid(s))
            .ok_or_else(|| invalid("Invalid Linear issue"))?;
        let team = target["team"]["id"]
            .as_str()
            .filter(|s| uuid(s))
            .ok_or_else(|| invalid("Invalid Linear team"))?;
        let mut filter = json!({"team":{"id":{"eq":team}}});
        if uuid(state) {
            filter["id"] = json!({"eq":state});
        } else {
            filter["name"] = json!({"eqIgnoreCase":state});
        }
        let matches = self.query("ResolveState", json!({"filter":filter}), "workflowStates")?;
        let nodes = matches["nodes"]
            .as_array()
            .ok_or_else(|| invalid("Invalid Linear workflow response"))?;
        let [one] = nodes.as_slice() else {
            return Err(invalid(
                "State must identify exactly one workflow state in the issue's team",
            ));
        };
        let state_id = one["id"]
            .as_str()
            .filter(|s| uuid(s))
            .ok_or_else(|| invalid("Invalid Linear workflow state ID"))?;
        self.update_state_id(issue, state_id)
    }

    fn update_state_id(&self, issue: &str, state_id: &str) -> io::Result<Value> {
        let updated = self.query(
            "Status",
            json!({"id":issue,"input":{"stateId":state_id}}),
            "issueUpdate",
        )?;
        if updated["success"] != true
            || updated["issue"]["id"] != issue
            || updated["issue"]["state"]["id"] != state_id
        {
            return Err(io::Error::other(
                "Linear did not confirm the requested issue state",
            ));
        }
        Ok(updated["issue"].clone())
    }
    pub fn add_comment(
        &self,
        id: &str,
        body: &str,
        reply_to: Option<&str>,
        write_id: Option<&str>,
    ) -> io::Result<Value> {
        check_body(body)?;
        if reply_to.into_iter().chain(write_id).any(|id| !uuid(id)) {
            return Err(invalid("Comment reply and write IDs must be UUIDs"));
        }
        let target = self.query("Target", json!({"id":issue_id(id)?}), "issue")?;
        let issue = target["id"]
            .as_str()
            .filter(|id| uuid(id))
            .ok_or_else(|| invalid("Invalid Linear issue identity"))?;
        if let Some(parent) = reply_to {
            let comment = self.comment(parent)?;
            if comment["issue"]["id"].as_str() != Some(issue) {
                return Err(invalid("Parent comment belongs to another issue"));
            }
        }
        let mut input = json!({"issueId":issue,"body":body});
        if let Some(parent) = reply_to {
            input["parentId"] = parent.into();
        }
        if let Some(id) = write_id {
            input["id"] = id.into();
        }
        let result = self
            .query("Comment", json!({"input":input}), "commentCreate")
            .and_then(comment_result);
        if let (Err(_), Some(id)) = (&result, write_id)
            && let Ok(found) = self.comment(id)
        {
            if found["issue"]["id"].as_str() == Some(issue)
                && found["parent"]["id"].as_str() == reply_to
                && found["body"].as_str() == Some(body)
            {
                return Ok(found);
            }
            return Err(invalid("Write ID already belongs to a different comment"));
        }
        result
    }
    fn comment(&self, id: &str) -> io::Result<Value> {
        self.query("CommentById", json!({"id":id}), "comment")
    }
    pub fn edit_comment(&self, id: &str, body: &str) -> io::Result<Value> {
        check_body(body)?;
        if !uuid(id) {
            return Err(invalid("A comment UUID is required"));
        }
        let result = self.query(
            "Edit",
            json!({"id":id,"input":{"body":body}}),
            "commentUpdate",
        )?;
        comment_result(result)
    }
}

fn comment_result(value: Value) -> io::Result<Value> {
    if value["success"] != true || value["comment"]["id"].as_str().is_none() {
        return Err(io::Error::other(
            "Linear did not confirm the comment mutation",
        ));
    }
    Ok(value["comment"].clone())
}
fn team_filter(team: &str) -> Value {
    if uuid(team) {
        json!({"id":{"eq":team}})
    } else {
        json!({"key":{"eq":team}})
    }
}
fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(n, b)| {
            if matches!(n, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn issue_id(value: &str) -> io::Result<&str> {
    let key = if let Some(path) = value.strip_prefix("https://linear.app/") {
        let mut parts = path.split(['/', '?', '#']);
        let valid =
            parts.next().is_some_and(|org| !org.is_empty()) && parts.next() == Some("issue");
        if !valid {
            return Err(invalid("Expected a Linear issue URL"));
        }
        parts.next().unwrap_or("")
    } else {
        value
    };
    if uuid(key)
        || (key.len() <= 128
            && key.rsplit_once('-').is_some_and(|(team, n)| {
                !team.is_empty()
                    && team.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    && !n.is_empty()
                    && n.bytes().all(|c| c.is_ascii_digit())
            }))
    {
        Ok(key)
    } else {
        Err(invalid(
            "Expected a Linear issue identifier, UUID or issue URL",
        ))
    }
}
fn check_body(body: &str) -> io::Result<()> {
    if body.trim().is_empty() || body.len() > 65_536 || body.contains('\0') {
        Err(invalid("A comment body of 1 to 65536 bytes is required"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_after_unconfirmed_comment_checks_the_original_issue_and_body() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = Linear::new("fake-local-key").unwrap();
        client.endpoint = format!("http://{}/graphql", listener.local_addr().unwrap());
        let issue = "49d999ba-add3-4674-b59d-64d331e33d91";
        let id = "55ab3840-c203-49b2-ae58-f5dc1b7856fd";
        let body = "line one\nline two";
        let server = std::thread::spawn(move || {
            for (field, variables, reply) in [
                (
                    "Target",
                    json!({"id":"ENG-1"}),
                    json!({"data":{"issue":{"id":issue}}}),
                ),
                (
                    "Comment",
                    json!({"input":{"issueId":issue,"body":body,"id":id}}),
                    json!({"errors":[{"message":"ID already exists"}]}),
                ),
                (
                    "CommentById",
                    json!({"id":id}),
                    json!({"data":{"comment":{"id":id,"issue":{"id":issue},"body":body,"parent":null}}}),
                ),
            ] {
                let (mut conn, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut conn);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, "POST /graphql HTTP/1.1\r\n");
                let mut len = None;
                let mut auth = false;
                loop {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    if name.eq_ignore_ascii_case("authorization") {
                        auth = value.trim() == "fake-local-key";
                    }
                    if name.eq_ignore_ascii_case("content-length") {
                        len = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                assert!(auth);
                let mut bytes = vec![0; len.unwrap()];
                reader.read_exact(&mut bytes).unwrap();
                let received: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(received["variables"], variables);
                assert_eq!(received["operationName"], field);
                assert_eq!(received["query"], DOCUMENTS);
                let text = reply.to_string();
                write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
        });
        assert_eq!(
            client.add_comment("ENG-1", body, None, Some(id)).unwrap()["id"],
            id
        );
        server.join().unwrap();
    }
    #[test]
    fn inputs_are_stable_ids_and_only_confirmed_mutations_succeed() {
        assert_eq!(
            issue_id("https://linear.app/team/issue/ENG-23/fix?x=1").unwrap(),
            "ENG-23"
        );
        assert!(issue_id("https://another.example/issue/ENG-23").is_err());
        assert!(issue_id("ENG-").is_err());
        assert!(check_body(" \n").is_err());
        assert!(comment_result(json!({"success":false})).is_err());
        assert!(uuid("61801b26-1bbc-45d5-9470-1fd201407967"));
    }
}
