//! GitHub Projects v2 for a selected user or organization on the selected GitHub instance.
//! Top-level results page with a caller cursor. A saved view uses its server-stored filter.
use super::{instance::Target, invalid, manage::graph_operation};
use serde_json::{Value, json};
use std::{io, path::Path};
const DOCUMENTS: &str = include_str!("projects.graphql");
pub mod discovery;
mod edit;
pub mod issue_types;
pub mod views;
pub use edit::{FieldEdit, FieldValue};

pub enum Select<'a> {
    Discover {
        query: Option<&'a str>,
    },
    Project {
        number: u32,
    },
    Views {
        number: u32,
    },
    View {
        number: u32,
        view: u32,
    },
    Fields {
        number: u32,
    },
    Items {
        number: u32,
        query: Option<&'a str>,
        view: Option<u32>,
    },
}
pub fn read(
    path: &Path,
    owner: Option<&str>,
    selection: Select<'_>,
    first: u32,
    after: Option<&str>,
) -> io::Result<Value> {
    let (target, token) = Target::select(path)?;
    read_at(
        &target.base,
        owner,
        selection,
        first,
        after,
        token.as_deref(),
    )
}
fn size(n: u32) -> io::Result<u32> {
    if n == 0 || n > i32::MAX as u32 {
        Err(invalid("Expected a positive GitHub project or view number"))
    } else {
        Ok(n)
    }
}
fn bounded_query(s: Option<&str>) -> io::Result<Option<&str>> {
    if s.is_some_and(|s| s.len() > 4096 || s.chars().any(char::is_control)) {
        Err(invalid(
            "GitHub Projects filter exceeds 4096 bytes or contains controls",
        ))
    } else {
        Ok(s)
    }
}
fn owner_login<'a>(base: &'a str, requested: Option<&'a str>) -> io::Result<&'a str> {
    let (_, repo) = base
        .rsplit_once("/repos/")
        .ok_or_else(|| invalid("Invalid GitHub repository endpoint"))?;
    let owner = requested.unwrap_or_else(|| repo.split('/').next().unwrap_or(""));
    if owner.is_empty()
        || owner.len() > 100
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid("Expected a GitHub user or organization login"));
    }
    Ok(owner)
}
fn selected_owner<'a>(data: &'a Value, owner: &str) -> io::Result<&'a Value> {
    let result = &data["repositoryOwner"];
    if result.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "GitHub Projects owner is unavailable to the selected account",
        ));
    }
    if result["login"]
        .as_str()
        .is_none_or(|s| !s.eq_ignore_ascii_case(owner))
    {
        return Err(invalid("GitHub returned another project owner"));
    }
    Ok(result)
}
fn selected_project(result: &Value, n: u32) -> io::Result<&Value> {
    let project = &result["projectV2"];
    if project.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "GitHub project is unavailable to the selected account",
        ));
    }
    if project["number"] != n || !project["id"].is_string() {
        return Err(invalid("GitHub returned another project"));
    }
    Ok(project)
}
fn read_at(
    base: &str,
    requested: Option<&str>,
    selection: Select<'_>,
    first: u32,
    after: Option<&str>,
    token: Option<&str>,
) -> io::Result<Value> {
    let owner = owner_login(base, requested)?;
    if !(1..=100).contains(&first)
        || after.is_some_and(|s| s.is_empty() || s.len() > 8192 || s.chars().any(char::is_control))
    {
        return Err(invalid("Invalid GitHub Projects page size or cursor"));
    }
    let mut vars = json!({"owner":owner});
    let (op, field, number, paged) = match selection {
        Select::Discover { query } => {
            vars["query"] = bounded_query(query)?.into();
            ("DiscoverProjects", "projectsV2", None, true)
        }
        Select::Project { number } => ("SelectedProject", "", Some(number), false),
        Select::Views { number } => ("ProjectViews", "views", Some(number), true),
        Select::View { number, view } => {
            vars["view"] = size(view)?.into();
            ("SelectedView", "view", Some(number), false)
        }
        Select::Fields { number } => ("ProjectFields", "fields", Some(number), true),
        Select::Items {
            number,
            query,
            view,
        } => {
            if query.is_some() && view.is_some() {
                return Err(invalid(
                    "Select either a saved view or an explicit Projects filter",
                ));
            }
            vars["query"] = if let Some(view) = view {
                let saved = read_at(
                    base,
                    Some(owner),
                    Select::View { number, view },
                    1,
                    None,
                    token,
                )?;
                match saved.get("filter") {
                    Some(Value::Null) => Value::Null,
                    Some(Value::String(s)) => bounded_query(Some(s.as_str()))?.into(),
                    _ => return Err(invalid("Missing GitHub saved view filter")),
                }
            } else {
                bounded_query(query)?.into()
            };
            ("ProjectItems", "items", Some(number), true)
        }
    };
    if paged {
        vars["first"] = first.into();
        vars["after"] = after.into();
    }
    if let Some(n) = number {
        vars["number"] = size(n)?.into();
    }
    let data = graph_operation(base, DOCUMENTS, Some(op), vars, token)?;
    let result = selected_owner(&data, owner)?;
    let target = if let Some(n) = number {
        let project = selected_project(result, n)?;
        if field.is_empty() {
            project
        } else {
            &project[field]
        }
    } else {
        &result[field]
    };
    if paged {
        let nodes = target["nodes"]
            .as_array()
            .ok_or_else(|| invalid("Missing GitHub Projects page"))?;
        if nodes.len() > first as usize
            || !target["totalCount"].is_u64()
            || !target["pageInfo"]["hasNextPage"].is_boolean()
            || target["pageInfo"]["hasNextPage"] == true
                && target["pageInfo"]["endCursor"]
                    .as_str()
                    .is_none_or(str::is_empty)
        {
            return Err(invalid("Incomplete GitHub Projects page"));
        }
    }
    if let Select::View { view, .. } = selection
        && (target["number"] != view || !target["id"].is_string())
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Selected GitHub project view was not returned",
        ));
    }
    Ok(target.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    fn ok(v: Value) -> (u16, String) {
        (200, v.to_string())
    }
    #[test]
    fn saved_view_reads_selected_project_then_filters_items_on_the_same_owner() {
        let data = |project: Value| json!({"data":{"repositoryOwner":{"login":"Acme","projectV2":project}}});
        let view = data(
            json!({"id":"P","number":4,"view":{"id":"V","number":2,"filter":"status:ready repo:acme/demo"}}),
        );
        let items = data(
            json!({"id":"P","number":4,"items":{"totalCount":2,"pageInfo":{"hasNextPage":true,"endCursor":"b"},"nodes":[{"id":"ITEM"}]}}),
        );
        let (result, req) = serve(vec![ok(view), ok(items)], |origin| {
            read_at(
                &format!("{origin}/repos/other/repo"),
                Some("acme"),
                Select::Items {
                    number: 4,
                    query: None,
                    view: Some(2),
                },
                1,
                Some("a"),
                Some("local"),
            )
        });
        assert_eq!(result.unwrap()["nodes"][0]["id"], "ITEM");
        assert_eq!(req[0].payload["operationName"], "SelectedView");
        assert_eq!(
            req[1].payload["variables"],
            json!({"owner":"acme","number":4,"first":1,"after":"a","query":"status:ready repo:acme/demo"})
        );
        assert!(req.iter().all(|r| r.method == "POST"
            && r.target == "/graphql"
            && r.headers.contains("authorization: bearer local")));
    }
    #[test]
    fn enterprise_project_uses_the_selected_instances_graphql_path() {
        let reply =
            json!({"data":{"repositoryOwner":{"login":"acme","projectV2":{"id":"P","number":7}}}});
        let (result, requests) = serve(vec![ok(reply)], |origin| {
            read_at(
                &format!("{origin}/api/v3/repos/acme/demo"),
                None,
                Select::Project { number: 7 },
                1,
                None,
                Some("enterprise-only"),
            )
        });
        assert_eq!(result.unwrap()["id"], "P");
        assert_eq!(requests[0].target, "/api/graphql");
        assert!(
            requests[0]
                .headers
                .contains("authorization: bearer enterprise-only")
        );
    }

    #[test]
    fn wrong_owner_and_partial_graphql_errors_do_not_yield_rows() {
        let replies = [
            json!({"data":{"repositoryOwner":{"login":"other","projectsV2":{}}}}),
            json!({"errors":[{"type":"FORBIDDEN"}],"data":{"repositoryOwner":{"login":"acme"}}}),
        ];
        for (i, r) in replies.into_iter().enumerate() {
            let (result, _) = serve(vec![ok(r)], |origin| {
                read_at(
                    &format!("{origin}/repos/acme/r"),
                    None,
                    Select::Discover { query: None },
                    20,
                    None,
                    Some("local"),
                )
            });
            let e = result.unwrap_err();
            if i == 1 {
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
            }
        }
    }
}
