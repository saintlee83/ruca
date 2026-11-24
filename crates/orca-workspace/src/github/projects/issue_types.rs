//! Read and assign issue types within the GitHub repository selected by the checkout.
use super::super::{
    instance::Target,
    invalid,
    manage::{graph_data, graph_operation, graph_response, node_id},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io, path::Path};

const LIST: &str = "query RucaIssueTypes($owner:String!,$repo:String!){repository(owner:$owner,name:$repo){id nameWithOwner issueTypes(first:50){nodes{id name color description}}}}";
const IDENTITY: &str = "query RucaIssueTypeRepository($owner:String!,$repo:String!){repository(owner:$owner,name:$repo){id nameWithOwner}}";
const SCOPE: &str = "query RucaIssueTypeTarget($owner:String!,$repo:String!,$number:Int!,$select:Boolean!,$after:String){repository(owner:$owner,name:$repo){id nameWithOwner issue(number:$number){id number viewerCanType repository{id}} issueTypes(first:100,after:$after) @include(if:$select){nodes{id isEnabled} pageInfo{hasNextPage endCursor}}}}";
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
    let pinned = Target::select(path)?;
    let (target, token) = &pinned;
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
        if Target::select(path)? == pinned {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub origin or selected account credentials changed",
            ))
        }
    };
    let result = match edit {
        Edit::List => list_at(&target.base, slug, token.as_deref())?,
        Edit::Set { number, kind } => {
            update_at(&target.base, slug, token.as_deref(), number, kind, verify)?
        }
    };
    verify()?;
    Ok(result)
}
fn update_at(
    base: &str,
    slug: &str,
    token: Option<&str>,
    number: u32,
    kind: Option<&str>,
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
    let (repo_id, issue_id) = loop {
        verify()?;
        let data = graph_operation(
            base,
            SCOPE,
            Some("RucaIssueTypeTarget"),
            vars.clone(),
            token,
        )?;
        let repo = repository(&data, slug)?;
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
        let current = (repo["id"].as_str().unwrap().to_owned(), id.to_owned());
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
    verify()?;
    let data = graph_operation(
        base,
        UPDATE,
        Some("RucaUpdateIssueType"),
        json!({"issue":issue_id,"kind":kind}),
        token,
    )?;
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
    Ok(json!({"ok":true}))
}
