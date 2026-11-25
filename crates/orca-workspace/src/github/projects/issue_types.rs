//! Read and assign issue types within the GitHub repository selected by the checkout.
mod paired;
use super::super::{
    instance::Target,
    invalid,
    manage::{graph_data, graph_operation, graph_response, node_id},
};
pub use paired::Authority;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io, path::Path};

const LIST: &str = "query RucaIssueTypes($owner:String!,$repo:String!){repository(owner:$owner,name:$repo){id nameWithOwner issueTypes(first:50){nodes{id name color description}}}}";
const IDENTITY: &str = "query RucaIssueTypeRepository($owner:String!,$repo:String!){repository(owner:$owner,name:$repo){id nameWithOwner}}";
const SCOPE: &str = "query RucaIssueTypeTarget($owner:String!,$repo:String!,$number:Int!,$select:Boolean!,$after:String){viewer{id} repository(owner:$owner,name:$repo){id nameWithOwner issue(number:$number){id number viewerCanType repository{id} issueType{id}} issueTypes(first:100,after:$after) @include(if:$select){nodes{id isEnabled} pageInfo{hasNextPage endCursor}}}}";
const UPDATE: &str = "mutation RucaUpdateIssueType($issue:ID!,$kind:ID){updateIssueIssueType(input:{issueId:$issue,issueTypeId:$kind}){issue{id number repository{id nameWithOwner} issueType{id}}}}";

fn variables(slug: &str) -> io::Result<Value> {
    let (owner, repo) = slug
        .split_once('/')
        .ok_or_else(|| invalid("Missing selected GitHub repository"))?;
    Ok(json!({"owner":owner,"repo":repo}))
}
fn repository<'a>(data: &'a Value, slug: &str) -> io::Result<&'a Value> {
    let repo = &data["repository"];
    if repo.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Selected GitHub repository is unavailable",
        ));
    }
    if repo["nameWithOwner"]
        .as_str()
        .is_none_or(|s| !s.eq_ignore_ascii_case(slug))
        || repo["id"].as_str().is_none_or(|s| !node_id(s))
    {
        return Err(invalid("GitHub returned a different repository"));
    }
    Ok(repo)
}
fn unsupported(response: &Value) -> bool {
    response["errors"].as_array().is_some_and(|errors| {
        !errors.is_empty()
            && errors.iter().all(|e| {
                let code = e["extensions"]["code"]
                    .as_str()
                    .or_else(|| e["type"].as_str());
                matches!(code, Some("undefinedField" | "GRAPHQL_VALIDATION_FAILED"))
                    && (e["extensions"]["fieldName"] == "issueTypes"
                        || e["message"].as_str().is_some_and(|m| {
                            m.contains("issueTypes")
                                && (m.contains("doesn't exist") || m.contains("Cannot query field"))
                        }))
            })
    })
}

pub(crate) fn list_at(base: &str, slug: &str, token: Option<&str>) -> io::Result<Value> {
    let vars = variables(slug)?;
    let response = graph_response(base, LIST, Some("RucaIssueTypes"), vars.clone(), token)?;
    if unsupported(&response) {
        // A missing GHES field may be tolerated only after checking this account can still see the repository.
        repository(
            &graph_operation(base, IDENTITY, Some("RucaIssueTypeRepository"), vars, token)?,
            slug,
        )?;
        return Ok(json!({"ok":true,"types":[]}));
    }
    let data = graph_data(response)?;
    let repo = repository(&data, slug)?;
    let mut types = Vec::new();
    if !repo["issueTypes"].is_null() {
        let nodes = repo["issueTypes"]["nodes"]
            .as_array()
            .filter(|v| v.len() <= 50)
            .ok_or_else(|| invalid("Invalid GitHub issue type list"))?;
        for node in nodes {
            let (Some(id), Some(name)) = (
                node["id"].as_str().filter(|s| node_id(s)),
                node["name"].as_str(),
            ) else {
                continue;
            };
            types.push(json!({"id":id,"name":name,"color":node["color"].as_str(),"description":node["description"].as_str()}));
        }
    }
    Ok(json!({"ok":true,"types":types}))
}

pub enum Edit<'a> {
    List,
    Set { number: u32, kind: Option<&'a str> },
}
pub fn run(path: &Path, owner: Option<&str>, edit: Edit<'_>) -> io::Result<Value> {
    let pinned = Target::selection(path)?;
    let target = &pinned.target;
    let token = &pinned.token;
    let slug = &target.slug;
    if owner.is_some_and(|o| {
        !slug
            .split_once('/')
            .is_some_and(|v| o.eq_ignore_ascii_case(v.0))
    }) {
        return Err(invalid(
            "Issue types belong to the owner of the selected checkout",
        ));
    }
    let verify = || {
        if Target::selection(path)? == pinned {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub origin or selected account credentials changed",
            ))
        }
    };
    match edit {
        Edit::List => {
            let result = list_at(&target.base, slug, token.as_deref())?;
            verify()?;
            Ok(result)
        }
        Edit::Set { number, kind } => {
            update_at(&target.base, slug, token.as_deref(), number, kind, verify)
        }
    }
}
fn update_at(
    base: &str,
    slug: &str,
    token: Option<&str>,
    number: u32,
    kind: Option<&str>,
    verify: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    update_shared(base, slug, token, number, kind, None, verify)
}
pub(crate) fn update_shared(
    base: &str,
    slug: &str,
    token: Option<&str>,
    number: u32,
    kind: Option<&str>,
    authority: Option<&Authority>,
    verify: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    if !(1..=i32::MAX as u32).contains(&number) || kind.is_some_and(|s| !node_id(s)) {
        return Err(invalid(
            "Expected a positive GitHub issue number and a valid issue type ID",
        ));
    }
    let mut vars = variables(slug)?;
    vars["number"] = number.into();
    vars["select"] = kind.is_some().into();
    vars["after"] = Value::Null;
    let mut seen = BTreeSet::new();
    let mut identity = None;
    let (repo_id, issue_id, initial_type) = loop {
        verify()?;
        let data = graph_operation(
            base,
            SCOPE,
            Some("RucaIssueTypeTarget"),
            vars.clone(),
            token,
        )?;
        let repo = repository(&data, slug)?;
        if let Some(grant) = authority {
            grant.verify_scope(&data)?;
        }
        let issue = &repo["issue"];
        if issue.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Selected GitHub issue is unavailable",
            ));
        }
        let id = issue["id"]
            .as_str()
            .filter(|s| node_id(s))
            .ok_or_else(|| invalid("Missing GitHub issue ID"))?;
        if issue["number"] != number || issue["repository"]["id"] != repo["id"] {
            return Err(invalid("GitHub returned a different issue"));
        }
        if issue["viewerCanType"] != true {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The selected account cannot set this issue's type",
            ));
        }
        let current = (
            repo["id"].as_str().unwrap().to_owned(),
            id.to_owned(),
            authority
                .map(|_| paired::current_type(issue))
                .transpose()?
                .flatten(),
        );
        if identity.as_ref().is_some_and(|old| old != &current) {
            return Err(invalid(
                "GitHub issue changed while checking its available types",
            ));
        }
        let Some(kind) = kind else {
            break current;
        };
        let list = &repo["issueTypes"];
        let nodes = list["nodes"]
            .as_array()
            .filter(|nodes| nodes.len() <= 100)
            .ok_or_else(|| invalid("Could not verify the available issue types"))?;
        if nodes
            .iter()
            .any(|n| n["id"] == kind && n["isEnabled"] == true)
        {
            break current;
        }
        let next = list["pageInfo"]["endCursor"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 8192);
        if list["pageInfo"]["hasNextPage"] != true
            || seen.len() >= 9
            || next.is_none_or(|c| !seen.insert(c.to_owned()))
        {
            return Err(invalid(
                "Choose an enabled issue type from the selected repository",
            ));
        }
        vars["after"] = json!(next);
        identity = Some(current);
    };
    let state = |grant: &Authority| {
        verify()?;
        let state = grant.state(base, slug, token, number, &issue_id)?;
        verify()?;
        Ok::<_, io::Error>(state)
    };
    if let Some(grant) = authority {
        let observed = state(grant)?;
        if observed.as_deref() == kind {
            return Ok(json!({"ok":true}));
        }
        if observed != initial_type {
            return Err(invalid(
                "The GitHub issue type changed. Refresh before editing",
            ));
        }
    }
    verify()?;
    let response = graph_operation(
        base,
        UPDATE,
        Some("RucaUpdateIssueType"),
        json!({"issue":issue_id,"kind":kind}),
        token,
    );
    let data = match response {
        Ok(data) => data,
        Err(e) => {
            // A disconnected state-changing request can have landed. Re-read once, without retrying the mutation.
            if let Some(grant) = authority
                && !matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                )
                && state(grant)?.as_deref() == kind
            {
                return Ok(json!({"ok":true}));
            }
            return Err(e);
        }
    };
    let returned = &data["updateIssueIssueType"]["issue"];
    if returned["id"] != issue_id
        || returned["number"] != number
        || returned["repository"]["id"] != repo_id
        || returned["repository"]["nameWithOwner"]
            .as_str()
            .is_none_or(|n| !n.eq_ignore_ascii_case(slug))
        || !returned
            .as_object()
            .is_some_and(|m| m.contains_key("issueType"))
        || match kind {
            Some(k) => returned["issueType"]["id"] != k,
            None => !returned["issueType"].is_null(),
        }
    {
        return Err(invalid(
            "GitHub did not confirm the requested issue and type",
        ));
    }
    if let Some(grant) = authority
        && state(grant)?.as_deref() != kind
    {
        return Err(invalid(
            "The requested GitHub issue type could not be confirmed",
        ));
    }
    verify()?;
    Ok(json!({"ok":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::service_test::serve;
    fn reply(v: Value) -> (u16, String) {
        (200, v.to_string())
    }
    fn target() -> Value {
        json!({"data":{"repository":{"id":"R1","nameWithOwner":"AcMe/Demo","issue":{"id":"I3","number":3,"viewerCanType":true,"repository":{"id":"R1"}},"issueTypes":{"nodes":[{"id":"T1","isEnabled":true}],"pageInfo":{"hasNextPage":false,"endCursor":null}}}}})
    }
    fn receipt(kind: Option<&str>) -> Value {
        json!({"data":{"updateIssueIssueType":{"issue":{"id":"I3","number":3,"repository":{"id":"R1","nameWithOwner":"acme/demo"},"issueType":kind.map(|id|json!({"id":id}))}}}})
    }
    #[test]
    fn paired_type_edits_compare_identity_and_recover_an_applied_write_once() {
        let mut before = target();
        before["data"]["viewer"] = json!({"id":"U1"});
        before["data"]["repository"]["issue"]["issueType"] = Value::Null;
        let mut after = before.clone();
        after["data"]["repository"]["issue"]["issueType"] = json!({"id":"T1"});
        let mut other = after.clone();
        other["data"]["viewer"]["id"] = "U2".into();
        let responses = vec![
            reply(before.clone()),
            reply(before.clone()),
            reply(before),
            (502, String::new()),
            reply(after.clone()),
            reply(after.clone()),
            reply(after),
            reply(other),
        ];
        let (_, requests) = serve(responses, |root| {
            let base = format!("{root}/repos/acme/demo");
            let grant = Authority::pin(&base, "acme/demo", Some("qa")).unwrap();
            let edit = || {
                update_shared(
                    &base,
                    "acme/demo",
                    Some("qa"),
                    3,
                    Some("T1"),
                    Some(&grant),
                    || Ok(()),
                )
            };
            assert_eq!(edit().unwrap(), json!({"ok":true}));
            assert_eq!(edit().unwrap(), json!({"ok":true}));
            assert_eq!(edit().unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        });
        let writes: Vec<_> = requests
            .iter()
            .filter(|r| r.payload["operationName"] == "RucaUpdateIssueType")
            .collect();
        assert_eq!(writes.len(), 1);
        assert_eq!(
            writes[0].payload["variables"],
            json!({"issue":"I3","kind":"T1"})
        );
    }
    #[test]
    fn selected_repository_issue_type_list_and_verified_old_schema() {
        let field =
            json!({"errors":[{"extensions":{"code":"undefinedField","fieldName":"issueTypes"}}]});
        let repo = json!({"data":{"repository":{"id":"R","nameWithOwner":"acme/demo"}}});
        let (value, req) = serve(vec![reply(field.clone()), reply(repo)], |root| {
            list_at(
                &format!("{root}/api/v3/repos/acme/demo"),
                "acme/demo",
                Some("qa"),
            )
        });
        assert_eq!(value.unwrap(), json!({"ok":true,"types":[]}));
        assert_eq!(req.len(), 2);
        assert!(req.iter().all(|r| r.target == "/api/graphql"));
        let mut wrong = target();
        wrong["data"]["repository"]["nameWithOwner"] = json!("other/demo");
        assert!(
            serve(vec![reply(field), reply(wrong)], |root| list_at(
                &format!("{root}/repos/acme/demo"),
                "acme/demo",
                Some("qa")
            ))
            .0
            .is_err()
        );
        let errors = json!({"errors":[{"type":"FORBIDDEN"},{"extensions":{"code":"undefinedField","fieldName":"issueTypes"}}]});
        assert!(
            serve(vec![reply(errors)], |root| list_at(
                &format!("{root}/repos/acme/demo"),
                "acme/demo",
                Some("qa")
            ))
            .0
            .is_err()
        );
        let mut selected = target();
        selected["data"]["repository"]["issueTypes"]["nodes"] = json!([null,{"id":"T","name":"Bug","description":"a defect","color":"RED"},{"id":"missing"}]);
        let (value, req) = serve(vec![reply(selected)], |root| {
            list_at(&format!("{root}/repos/acme/demo"), "acme/demo", Some("qa"))
        });
        assert_eq!(
            value.unwrap()["types"],
            json!([{"id":"T","name":"Bug","description":"a defect","color":"RED"}])
        );
        assert_eq!(req[0].target, "/graphql");
    }
    #[test]
    fn issue_type_edit_requires_scope_permission_and_verified_receipt() {
        for kind in [Some("T1"), None] {
            let (res, requests) = serve(vec![reply(target()), reply(receipt(kind))], |root| {
                update_at(
                    &format!("{root}/repos/acme/demo"),
                    "acme/demo",
                    Some("qa"),
                    3,
                    kind,
                    || Ok(()),
                )
            });
            assert_eq!(res.unwrap(), json!({"ok":true}));
            assert_eq!(
                requests[1].payload["variables"],
                json!({"issue":"I3","kind":kind})
            );
        }
        for (pointer, bad) in [
            ("/data/repository/nameWithOwner", json!("other/demo")),
            ("/data/repository/issue/number", json!(10)),
            ("/data/repository/issue/repository/id", json!("R2")),
            ("/data/repository/issue/viewerCanType", json!(false)),
            (
                "/data/repository/issueTypes/nodes/0/isEnabled",
                json!(false),
            ),
            ("/data/repository/issueTypes/nodes/0/id", json!("foreign")),
        ] {
            let mut data = target();
            *data.pointer_mut(pointer).unwrap() = bad;
            let (res, req) = serve(vec![reply(data)], |root| {
                update_at(
                    &format!("{root}/repos/acme/demo"),
                    "acme/demo",
                    Some("qa"),
                    3,
                    Some("T1"),
                    || Ok(()),
                )
            });
            assert!(res.is_err());
            assert_eq!(req.len(), 1);
        }
        let mut changed = receipt(Some("T1"));
        changed["data"]["updateIssueIssueType"]["issue"]["issueType"] = Value::Null;
        assert!(
            serve(vec![reply(target()), reply(changed)], |root| update_at(
                &format!("{root}/repos/acme/demo"),
                "acme/demo",
                Some("qa"),
                3,
                Some("T1"),
                || Ok(())
            ))
            .0
            .is_err()
        );
    }
    #[test]
    fn paged_type_membership_and_revocation_before_mutation() {
        let mut page = target();
        page["data"]["repository"]["issueTypes"] =
            json!({"nodes":[],"pageInfo":{"hasNextPage":true,"endCursor":"next"}});
        let (res, req) = serve(
            vec![reply(page), reply(target()), reply(receipt(Some("T1")))],
            |root| {
                update_at(
                    &format!("{root}/repos/acme/demo"),
                    "acme/demo",
                    Some("qa"),
                    3,
                    Some("T1"),
                    || Ok(()),
                )
            },
        );
        assert!(res.is_ok());
        assert_eq!(req[1].payload["variables"]["after"], "next");
        let called = std::cell::Cell::new(false);
        let (res, req) = serve(vec![reply(target())], |root| {
            update_at(
                &format!("{root}/repos/acme/demo"),
                "acme/demo",
                Some("qa"),
                3,
                None,
                || {
                    if called.replace(true) {
                        Err(io::ErrorKind::PermissionDenied.into())
                    } else {
                        Ok(())
                    }
                },
            )
        });
        assert!(res.is_err());
        assert_eq!(req.len(), 1);
    }
}
