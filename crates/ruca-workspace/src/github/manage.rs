//! GitHub.com pull-request review management. Numeric selectors are scoped to the checkout.
//! GraphQL node selectors are resolved against that pull request before a thread or reaction write.
use super::{
    MergeStrategy, PullAction, STACK_AUTO_MERGE, check_commit, check_no_stack, invalid, needed,
    read_json, repository_url, request, token,
};
use reqwest::Method;
use serde_json::{Value, json};
use std::{collections::HashSet, io, path::Path};

const ACCEPT: &str = "application/vnd.github+json";
pub enum Reviewers {
    List,
    Add,
    Remove,
}

fn reviewers_at(
    base: &str,
    number: u64,
    action: Reviewers,
    users: &[String],
    teams: &[String],
    token: Option<&str>,
) -> io::Result<Value> {
    if number == 0 {
        return Err(invalid("Expected a positive pull request number"));
    }
    let path = format!("/pulls/{number}/requested_reviewers");
    let read = || -> io::Result<Value> {
        let v: Value = read_json(request(Method::GET, base, &path, ACCEPT, None, token)?)?;
        if !v["users"].is_array() || !v["teams"].is_array() {
            return Err(invalid("Missing GitHub requested reviewers"));
        }
        Ok(v)
    };
    if matches!(action, Reviewers::List) {
        return read();
    }
    validate_reviewers(users, teams)?;
    let add = matches!(action, Reviewers::Add);
    let method = if add { Method::POST } else { Method::DELETE };
    request(
        method,
        base,
        &path,
        ACCEPT,
        Some(json!({"reviewers":users,"team_reviewers":teams})),
        token,
    )
    .map_err(write_error)?;
    let state = read().map_err(write_error)?;
    confirm_reviewers(&state, users, teams, add)?;
    Ok(state)
}

pub(super) fn validate_reviewers(users: &[String], teams: &[String]) -> io::Result<()> {
    for names in [users, teams] {
        let mut unique = HashSet::new();
        for name in names {
            if name.is_empty()
                || name.len() > 100
                || !name.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'[' | b']')
                })
                || !unique.insert(name.to_ascii_lowercase())
            {
                return Err(invalid("Expected unique GitHub logins and team slugs"));
            }
        }
    }
    if users.is_empty() && teams.is_empty() {
        return Err(invalid("Select at least one user or team"));
    }
    Ok(())
}
pub(super) fn confirm_reviewers(
    state: &Value,
    users: &[String],
    teams: &[String],
    add: bool,
) -> io::Result<()> {
    for (requested, collection, field) in [(users, "users", "login"), (teams, "teams", "slug")] {
        let rows = state[collection]
            .as_array()
            .ok_or_else(|| write_error("missing reviewer list"))?;
        if rows.iter().any(|r| r[field].as_str().is_none())
            || requested.iter().any(|name| {
                rows.iter().any(|r| {
                    r[field]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                }) != add
            })
        {
            return Err(write_error(
                "requested reviewer membership differs from the response",
            ));
        }
    }
    Ok(())
}
pub fn reviewers(
    path: &Path,
    number: u64,
    action: Reviewers,
    users: &[String],
    teams: &[String],
) -> io::Result<Value> {
    reviewers_at(
        &repository_url(path)?,
        number,
        action,
        users,
        teams,
        token(path)?.as_deref(),
    )
}

pub enum Change<'a> {
    Draft(bool),
    Viewed {
        file: &'a str,
        viewed: bool,
    },
    Thread {
        node: &'a str,
        resolved: bool,
    },
    Reaction {
        node: &'a str,
        content: &'a str,
        add: bool,
    },
    AutoMerge {
        commit: &'a str,
        method: MergeStrategy,
    },
    DisableAutoMerge,
}
pub(super) fn write_error(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "GitHub write outcome unverified ({e}). Inspect the selected pull request before retrying."
    ))
}

fn graphql(base: &str, query: &str, variables: Value, token: Option<&str>) -> io::Result<Value> {
    graph_operation(base, query, None, variables, token)
}

pub(super) fn graph_operation(
    base: &str,
    query: &str,
    operation: Option<&str>,
    variables: Value,
    token: Option<&str>,
) -> io::Result<Value> {
    graph_data(graph_response(base, query, operation, variables, token)?)
}

pub(super) fn graph_response(
    base: &str,
    query: &str,
    operation: Option<&str>,
    variables: Value,
    token: Option<&str>,
) -> io::Result<Value> {
    let reply = graph_request(base, query, operation, variables, token)?;
    let headers = reply.headers().clone();
    let reply: Value = read_json(reply)?;
    // GitHub refuses this one with the status 200.
    if matches!(
        reply["errors"][0]["type"].as_str(),
        Some("RATE_LIMITED" | "RATE_LIMIT")
    ) {
        super::limit::note(base, token, &headers);
    }
    Ok(reply)
}

pub(super) fn graph_request(
    base: &str,
    query: &str,
    operation: Option<&str>,
    variables: Value,
    token: Option<&str>,
) -> io::Result<reqwest::blocking::Response> {
    if token.is_none() {
        return Err(needed("load or change this"));
    }
    let url = graph_url(base)?;
    request(
        Method::POST,
        &url,
        "",
        ACCEPT,
        Some(json!({"query":query,"variables":variables,"operationName":operation})),
        token,
    )
}

pub(super) fn graph_url(base: &str) -> io::Result<String> {
    let (origin, _) = base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?;
    Ok(match origin.strip_suffix("/api/v3") {
        Some(host) => format!("{host}/api/graphql"),
        None => format!("{origin}/graphql"),
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum GraphFailure {
    AuthRequired,
    Forbidden,
    NotFound,
    RateLimited,
    Schema,
    Rejected,
}
impl std::fmt::Display for GraphFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AuthRequired | Self::Forbidden => "GitHub denied access for the selected account",
            Self::NotFound => "GitHub could not find the selected resource",
            Self::RateLimited => "GitHub rate-limited the selected account",
            Self::Schema | Self::Rejected => {
                "GitHub GraphQL rejected the operation or returned incomplete data"
            }
        })
    }
}
impl std::error::Error for GraphFailure {}

pub(super) fn graph_data(reply: Value) -> io::Result<Value> {
    if reply
        .get("errors")
        .is_some_and(|errors| errors.as_array().is_none_or(|e| !e.is_empty()))
        || !reply["data"].is_object()
    {
        let kind = reply["errors"]
            .as_array()
            .and_then(|e| e.first())
            .and_then(|e| {
                e["type"]
                    .as_str()
                    .or_else(|| e["extensions"]["code"].as_str())
            });
        use io::ErrorKind as K;
        let (kind, failure) = match kind {
            Some("UNAUTHENTICATED") => (K::PermissionDenied, GraphFailure::AuthRequired),
            Some("FORBIDDEN" | "UNAUTHORIZED" | "INSUFFICIENT_SCOPES") => {
                (K::PermissionDenied, GraphFailure::Forbidden)
            }
            Some("NOT_FOUND") => (K::NotFound, GraphFailure::NotFound),
            Some("RATE_LIMITED" | "RATE_LIMIT") => (K::Other, GraphFailure::RateLimited),
            Some("undefinedField" | "GRAPHQL_VALIDATION_FAILED") => {
                (K::InvalidInput, GraphFailure::Schema)
            }
            _ => (K::InvalidInput, GraphFailure::Rejected),
        };
        return Err(io::Error::new(kind, failure));
    }
    Ok(reply["data"].clone())
}
pub(super) fn node_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=' | b'+' | b'/'))
}
fn scoped_node(
    pr: &str,
    node: &str,
    thread: bool,
    graph: &mut impl FnMut(&str, Value) -> io::Result<Value>,
) -> io::Result<()> {
    if !node_id(node) {
        return Err(invalid("Invalid GitHub node ID"));
    }
    let query = if thread {
        "query($id:ID!){node(id:$id){... on PullRequestReviewThread{id pullRequest{id}}}}"
    } else {
        "query($id:ID!){node(id:$id){... on PullRequestReviewComment{id pullRequest{id}} ... on IssueComment{id commentPull:pullRequest{id}} ... on PullRequestReview{id pullRequest{id}}}}"
    };
    let data = graph(query, json!({"id":node}))?;
    let selected = &data["node"];
    let owner = selected
        .get("pullRequest")
        .or_else(|| selected.get("commentPull"));
    if selected["id"] != node || owner.is_none_or(|p| p["id"] != pr) {
        return Err(invalid(
            "Selected node does not belong to this pull request",
        ));
    }
    Ok(())
}
pub fn change(path: &Path, number: u64, change: Change<'_>) -> io::Result<Value> {
    change_at(
        &repository_url(path)?,
        number,
        change,
        token(path)?.as_deref(),
    )
}
fn change_at(
    base: &str,
    number: u64,
    change: Change<'_>,
    token: Option<&str>,
) -> io::Result<Value> {
    let pull = PullAction::Show(number).send(&format!("{base}/pulls"), token)?;
    change_selected(&pull, change, |query, vars| {
        graphql(base, query, vars, token)
    })
}

pub(super) fn change_selected(
    pull: &Value,
    change: Change<'_>,
    mut graph: impl FnMut(&str, Value) -> io::Result<Value>,
) -> io::Result<Value> {
    let pr = pull["node_id"]
        .as_str()
        .filter(|id| node_id(id))
        .ok_or_else(|| invalid("GitHub did not return a valid pull request node ID"))?;
    let mut vars = json!({"id":pr});
    let query = match change {
        Change::Draft(true) => {
            "mutation($id:ID!){result:convertPullRequestToDraft(input:{pullRequestId:$id}){pullRequest{id isDraft}}}"
        }
        Change::Draft(false) => {
            "mutation($id:ID!){result:markPullRequestReadyForReview(input:{pullRequestId:$id}){pullRequest{id isDraft}}}"
        }
        Change::Viewed { file, viewed } => {
            if file.is_empty()
                || file.len() > 4096
                || file.chars().any(char::is_control)
                || file.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(invalid("Expected a relative pull-request file path"));
            }
            vars["path"] = file.into();
            if viewed {
                "mutation($id:ID!,$path:String!){result:markFileAsViewed(input:{pullRequestId:$id,path:$path}){pullRequest{id}}}"
            } else {
                "mutation($id:ID!,$path:String!){result:unmarkFileAsViewed(input:{pullRequestId:$id,path:$path}){pullRequest{id}}}"
            }
        }
        Change::AutoMerge { commit, method } => {
            check_commit(commit)?;
            if pull["head"]["sha"]
                .as_str()
                .is_none_or(|s| !s.eq_ignore_ascii_case(commit))
            {
                return Err(invalid(
                    "PR head differs from the expected auto-merge commit",
                ));
            }
            check_no_stack(pull, STACK_AUTO_MERGE)?;
            vars["sha"] = commit.into();
            vars["method"] = match method {
                MergeStrategy::Merge => "MERGE",
                MergeStrategy::Squash => "SQUASH",
                MergeStrategy::Rebase => "REBASE",
            }
            .into();
            "mutation($id:ID!,$sha:GitObjectID!,$method:PullRequestMergeMethod!){result:enablePullRequestAutoMerge(input:{pullRequestId:$id,expectedHeadOid:$sha,mergeMethod:$method}){pullRequest{id autoMergeRequest{enabledAt} merged}}}"
        }
        Change::DisableAutoMerge => {
            "mutation($id:ID!){result:disablePullRequestAutoMerge(input:{pullRequestId:$id}){pullRequest{id autoMergeRequest{enabledAt}}}}"
        }
        Change::Thread { node, resolved } => {
            scoped_node(pr, node, true, &mut graph)?;
            vars["id"] = node.into();
            if resolved {
                "mutation($id:ID!){result:resolveReviewThread(input:{threadId:$id}){thread{id isResolved}}}"
            } else {
                "mutation($id:ID!){result:unresolveReviewThread(input:{threadId:$id}){thread{id isResolved}}}"
            }
        }
        Change::Reaction { node, content, add } => {
            if !matches!(
                content,
                "THUMBS_UP"
                    | "THUMBS_DOWN"
                    | "LAUGH"
                    | "HOORAY"
                    | "CONFUSED"
                    | "HEART"
                    | "ROCKET"
                    | "EYES"
            ) {
                return Err(invalid("Unknown GitHub reaction content"));
            }
            scoped_node(pr, node, false, &mut graph)?;
            vars = json!({"id":node,"content":content});
            if add {
                "mutation($id:ID!,$content:ReactionContent!){result:addReaction(input:{subjectId:$id,content:$content}){subject{id} reactionGroups{content viewerHasReacted}}}"
            } else {
                "mutation($id:ID!,$content:ReactionContent!){result:removeReaction(input:{subjectId:$id,content:$content}){subject{id} reactionGroups{content viewerHasReacted}}}"
            }
        }
    };
    let data = graph(query, vars).map_err(write_error)?;
    let result = &data["result"];
    let returned = &result["pullRequest"];
    let confirmed = match change {
        Change::Draft(expected) => returned["id"] == pr && returned["isDraft"] == expected,
        Change::Viewed { .. } => returned["id"] == pr,
        Change::AutoMerge { .. } => {
            returned["id"] == pr
                && (returned["autoMergeRequest"]["enabledAt"].is_string()
                    || returned["merged"] == true)
        }
        Change::DisableAutoMerge => {
            returned["id"] == pr && returned.get("autoMergeRequest") == Some(&Value::Null)
        }
        Change::Thread { node, resolved } => {
            result["thread"]["id"] == node && result["thread"]["isResolved"] == resolved
        }
        Change::Reaction { node, content, add } => {
            result["subject"]["id"] == node
                && result["reactionGroups"].as_array().is_some_and(|groups| {
                    groups.iter().any(|group| {
                        group["content"] == content && group["viewerHasReacted"] == add
                    })
                })
        }
    };
    if !confirmed {
        return Err(write_error(
            "response did not confirm the selected target and operation",
        ));
    }
    Ok(result.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    fn ok(v: Value) -> (u16, String) {
        (200, v.to_string())
    }
    fn pull() -> (u16, String) {
        ok(
            json!({"number":2,"node_id":"PR_A","head":{"sha":"1111111111111111111111111111111111111111"}}),
        )
    }
    #[test]
    fn requested_reviewers_preserve_unrelated_members_and_check_membership() {
        let steps = vec![
            (201, String::new()),
            ok(json!({"users":[{"login":"SAM"},{"login":"pat"}],"teams":[{"slug":"dev"}]})),
        ];
        let (result, req) = serve(steps, |s| {
            reviewers_at(
                &format!("{s}/repos/a/b"),
                2,
                Reviewers::Add,
                &["sam".into()],
                &["dev".into()],
                Some("test"),
            )
        });
        assert!(result.is_ok());
        assert_eq!(req[0].method, "POST");
        assert_eq!(
            req[0].payload,
            json!({"reviewers":["sam"],"team_reviewers":["dev"]})
        );
        assert_eq!(req[1].method, "GET");
        assert!(
            req.iter()
                .all(|r| r.target == "/repos/a/b/pulls/2/requested_reviewers")
        );
        let (result, req) = serve(
            vec![
                (200, String::new()),
                ok(json!({"users":[{"login":"Sam"}],"teams":[]})),
            ],
            |s| {
                reviewers_at(
                    &format!("{s}/repos/a/b"),
                    2,
                    Reviewers::Remove,
                    &["sam".into()],
                    &[],
                    Some("test"),
                )
            },
        );
        assert!(result.is_err());
        assert_eq!(req[0].method, "DELETE");
        assert_eq!(req.len(), 2);
    }
    #[test]
    fn selected_pull_owns_thread_or_comment_before_mutation() {
        let (result, req) = serve(
            vec![
                pull(),
                ok(json!({"data":{"node":{"id":"T","pullRequest":{"id":"OTHER"}}}})),
            ],
            |s| {
                change_at(
                    &format!("{s}/repos/a/b"),
                    2,
                    Change::Thread {
                        node: "T",
                        resolved: true,
                    },
                    Some("test"),
                )
            },
        );
        assert!(result.is_err());
        assert!(
            req[1].payload["query"]
                .as_str()
                .unwrap()
                .starts_with("query")
        );
        let (result, req) = serve(
            vec![
                pull(),
                ok(json!({"data":{"node":{"id":"T","pullRequest":{"id":"PR_A"}}}})),
                ok(json!({"data":{"result":{"thread":{"id":"T","isResolved":true}}}})),
            ],
            |s| {
                change_at(
                    &format!("{s}/repos/a/b"),
                    2,
                    Change::Thread {
                        node: "T",
                        resolved: true,
                    },
                    Some("test"),
                )
            },
        );
        assert!(result.is_ok());
        assert!(
            req[2].payload["query"]
                .as_str()
                .unwrap()
                .contains("resolveReviewThread")
        );
        assert_eq!(req[2].payload["variables"], json!({"id":"T"}));
        assert_eq!(req[2].target, "/graphql");
        let (result, req) = serve(
            vec![
                pull(),
                ok(json!({"data":{"node":{"id":"C","pullRequest":{"id":"PR_A"}}}})),
                ok(
                    json!({"data":{"result":{"subject":{"id":"C"},"reactionGroups":[{"content":"HEART","viewerHasReacted":false}]}}}),
                ),
            ],
            |s| {
                change_at(
                    &format!("{s}/repos/a/b"),
                    2,
                    Change::Reaction {
                        node: "C",
                        content: "HEART",
                        add: false,
                    },
                    Some("test"),
                )
            },
        );
        assert!(result.is_ok());
        assert_eq!(
            req[2].payload["variables"],
            json!({"id":"C","content":"HEART"})
        );
    }
    #[test]
    fn draft_auto_merge_and_file_confirmation_fail_closed() {
        let (result, req) = serve(
            vec![
                pull(),
                ok(json!({"data":{"result":{"pullRequest":{"id":"PR_A","isDraft":true}}}})),
            ],
            |s| {
                change_at(
                    &format!("{s}/repos/a/b"),
                    2,
                    Change::Draft(true),
                    Some("test"),
                )
            },
        );
        assert!(result.is_ok());
        assert!(
            req[1].payload["query"]
                .as_str()
                .unwrap()
                .contains("convertPullRequestToDraft")
        );
        let (result, req) = serve(vec![pull()], |s| {
            change_at(
                &format!("{s}/repos/a/b"),
                2,
                Change::AutoMerge {
                    method: MergeStrategy::Squash,
                    commit: "2222222222222222222222222222222222222222",
                },
                Some("test"),
            )
        });
        assert!(result.is_err());
        assert_eq!(req.len(), 1);
        let (result, req) = serve(
            vec![
                pull(),
                ok(json!({"errors":[{"message":"denied"}],"data":{}})),
            ],
            |s| {
                change_at(
                    &format!("{s}/repos/a/b"),
                    2,
                    Change::Viewed {
                        file: "a.rs",
                        viewed: true,
                    },
                    Some("test"),
                )
            },
        );
        assert!(result.unwrap_err().to_string().contains("unverified"));
        assert_eq!(
            req[1].payload["variables"],
            json!({"id":"PR_A","path":"a.rs"})
        );
    }
}
