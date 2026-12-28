//! Project reference resolution and ordered view summaries for one selected instance and project.
mod cell;
pub mod fields;
mod request;
pub mod table;
#[cfg(test)]
mod tests;
use super::super::{
    access,
    instance::{Selection, Target},
    invalid,
    manage::{GraphFailure, graph_operation, node_id},
};
use crate::accounts::{Access, gh_sign_in::Needed};
pub use cell::CellEdit;
pub use request::Request;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

/// The account and the repository with which a table was read.
#[derive(Clone)]
pub struct Reader {
    selection: Arc<Selection>,
    access: Option<Box<Access>>,
}

impl Reader {
    fn new(path: &Path, selection: Selection) -> Self {
        let access = access(path).ok().filter(|access| selection.used(access));
        Self {
            selection: Arc::new(selection),
            access: access.map(Box::new),
        }
    }

    /// The account, for the issues and pull requests in the table. None on an Enterprise
    /// server, and when another one was selected while the table was read.
    pub fn access(&self) -> Option<Box<Access>> {
        self.access.clone()
    }
}

const QUERY: &str = "query RucaProjectViews($owner:String!,$number:Int!,$list:Boolean!,$after:String){viewer{id} repositoryOwner(login:$owner){__typename id login ... on ProjectV2Owner{projectV2(number:$number){id number title views(first:20,after:$after) @include(if:$list){pageInfo{hasNextPage endCursor} nodes{id number name layout}}}}}}";

#[derive(PartialEq, Eq)]
pub struct Identity {
    viewer: String,
    owner: String,
    project: String,
}

impl Identity {
    pub fn project_id(&self) -> &str {
        &self.project
    }
}

fn missing(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, reason)
}

pub fn failure(e: io::Error) -> Value {
    if e.get_ref().is_some_and(|cause| cause.is::<Needed>()) {
        return json!({"ok":false,"error":{"type":"auth_required","message":e.to_string()}});
    }
    let graph = e.get_ref().and_then(|v| v.downcast_ref::<GraphFailure>());
    let status = e
        .get_ref()
        .and_then(|v| v.downcast_ref::<crate::github::HttpFailure>())
        .map(|s| s.0);
    let (kind, reason, message) = match (graph, status, e.kind()) {
        (Some(GraphFailure::AuthRequired), _, _) | (_, Some(401), _) => (
            "auth_required",
            None,
            "Sign in to the selected GitHub account.",
        ),
        (Some(GraphFailure::RateLimited), _, _) | (_, Some(429), _) => (
            "rate_limited",
            None,
            "GitHub rate-limited the selected account.",
        ),
        (Some(GraphFailure::Schema), _, _) => (
            "schema_drift",
            None,
            "This GitHub instance cannot provide the requested project fields.",
        ),
        (_, _, io::ErrorKind::NotFound) | (_, Some(404), _)
            if e.to_string() == "owner_not_found" =>
        {
            ("not_found", Some("owner_not_found"), "Owner not found.")
        }
        (_, _, io::ErrorKind::NotFound) | (_, Some(404), _) => {
            ("not_found", Some("project_not_found"), "Project not found.")
        }
        (_, _, io::ErrorKind::PermissionDenied) => (
            "scope_missing",
            None,
            "The selected account or its access to the project changed.",
        ),
        (_, _, io::ErrorKind::InvalidData) => (
            "schema_drift",
            None,
            "The selected instance returned incomplete GitHub Project data.",
        ),
        (_, _, io::ErrorKind::InvalidInput) => {
            let (reason, message) = match e.to_string().as_str() {
                "input_required" => ("input_required", "A project reference is required."),
                "input_too_large" => (
                    "input_too_large",
                    "The project reference exceeds 2048 bytes.",
                ),
                "input_unparseable" => (
                    "input_unparseable",
                    "Use a GitHub project URL or owner/number.",
                ),
                "invalid_owner_type" => ("invalid_owner_type", "Choose organization or user."),
                _ => (
                    "request_invalid",
                    "Could not validate the selected project or its view list.",
                ),
            };
            ("validation_error", Some(reason), message)
        }
        _ => (
            "network_error",
            Some("request_failed"),
            "Could not read the selected GitHub project.",
        ),
    };
    let mut error = json!({"type":kind,"message":message});
    if let Some(reason) = reason {
        error["reason"] = reason.into();
    }
    json!({"ok":false,"error":error})
}
struct Page {
    identity: Identity,
    owner_type: &'static str,
    project: Value,
}
fn page(
    base: &str,
    token: Option<&str>,
    request: &Request,
    list: bool,
    after: Option<&str>,
) -> io::Result<Page> {
    let vars = json!({"owner":request.owner,"number":request.number,"list":list,"after":after});
    selected_page(
        request,
        graph_operation(base, QUERY, Some("RucaProjectViews"), vars, token)?,
    )
}
fn selected_page(request: &Request, mut data: Value) -> io::Result<Page> {
    let owner = &data["repositoryOwner"];
    if owner.is_null() {
        return Err(missing("owner_not_found"));
    }
    let owner_type = match owner["__typename"].as_str() {
        Some("Organization") => "organization",
        Some("User") => "user",
        _ => return Err(invalid("Unexpected GitHub project owner type")),
    };
    if request
        .owner_type
        .as_deref()
        .is_some_and(|kind| kind != owner_type)
    {
        return Err(missing("owner_not_found"));
    }
    if owner["login"]
        .as_str()
        .is_none_or(|s| !s.eq_ignore_ascii_case(&request.owner))
    {
        return Err(invalid("GitHub returned another project owner"));
    }
    let project = &owner["projectV2"];
    if project.is_null() {
        return Err(missing("project_not_found"));
    }
    if project["number"] != request.number {
        return Err(invalid("GitHub returned another project number"));
    }
    let id = |v: &Value| {
        v.as_str()
            .filter(|s| node_id(s))
            .map(str::to_owned)
            .ok_or_else(|| invalid("Missing GitHub node identity"))
    };
    Ok(Page {
        identity: Identity {
            viewer: id(&data["viewer"]["id"])?,
            owner: id(&owner["id"])?,
            project: id(&project["id"])?,
        },
        owner_type,
        project: data["repositoryOwner"]["projectV2"].take(),
    })
}
pub(crate) fn pin(base: &str, token: Option<&str>, request: &Request) -> io::Result<Identity> {
    Ok(page(base, token, request, false, None)?.identity)
}
pub(crate) fn read_at(
    base: &str,
    token: Option<&str>,
    request: &Request,
    expected: Option<&Identity>,
    verify: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    let mut after = None;
    let mut seen = BTreeSet::new();
    let mut first = None;
    let mut views = Vec::new();
    let until = Instant::now() + Duration::from_secs(55);
    let mut bytes = 0;
    loop {
        verify()?;
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let got = page(base, token, request, request.list, after.as_deref())?;
        if expected
            .or(first.as_ref())
            .is_some_and(|p| *p != got.identity)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "GitHub project, owner or selected viewer changed",
            ));
        }
        verify()?;
        if !request.list {
            let title = got.project["title"].as_str().unwrap_or_default();
            if title.len() > 65536 {
                return Err(invalid("GitHub project title exceeds its limit"));
            }
            let mut r = json!({"ok":true,"owner":request.owner,"ownerType":got.owner_type,"number":request.number,"title":title,"host":request.host});
            if let Some(v) = request.view {
                r["viewNumber"] = v.into();
            }
            return Ok(r);
        }
        first.get_or_insert(got.identity);
        let connection = &got.project["views"];
        let nodes = connection["nodes"]
            .as_array()
            .filter(|a| a.len() <= 20)
            .ok_or_else(|| invalid("Invalid GitHub project views page"))?;
        for item in nodes {
            let (Some(id), Some(layout)) = (item["id"].as_str(), item["layout"].as_str()) else {
                continue;
            };
            let name = item["name"].as_str().unwrap_or_default();
            if !node_id(id) || layout.len() > 256 || name.len() > 65536 {
                return Err(invalid("Invalid GitHub project view"));
            }
            let row = json!({"id":id,"number":item["number"].as_i64().unwrap_or(0),"name":name,"layout":layout});
            bytes += serde_json::to_vec(&row)?.len() + 1;
            if bytes > 4 * 1024 * 1024 - 4096 {
                return Err(invalid("GitHub project views exceed the response limit"));
            }
            views.push(row);
        }
        match connection["pageInfo"]["hasNextPage"].as_bool() {
            Some(false) => return Ok(json!({"ok":true,"views":views})),
            Some(true) => {
                let cursor = connection["pageInfo"]["endCursor"]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control)
                    })
                    .ok_or_else(|| invalid("Missing GitHub project views cursor"))?;
                if seen.len() >= 199 || !seen.insert(cursor.to_owned()) {
                    return Err(invalid(
                        "GitHub project view pagination exceeded its bounds",
                    ));
                }
                after = Some(cursor.to_owned());
            }
            None => return Err(invalid("Incomplete GitHub project view pagination")),
        }
    }
}

pub fn run(path: &Path, make: impl FnOnce(&str, &str) -> io::Result<Request>) -> io::Result<Value> {
    let sel = Target::selection(path)?;
    let host = sel
        .target
        .web
        .strip_prefix("https://")
        .ok_or_else(|| invalid("Missing GitHub host"))?;
    let owner = sel.target.slug.split('/').next().unwrap_or_default();
    let result = make(host, owner).and_then(|req| {
        if req.host != host {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Select a checkout on the requested host",
            ));
        }
        read_at(&sel.target.base, sel.token.as_deref(), &req, None, || {
            if Target::selection(path)? == sel {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "GitHub origin or selected account changed",
                ))
            }
        })
    });
    Ok(result.unwrap_or_else(failure))
}
