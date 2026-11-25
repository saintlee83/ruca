//! The explicit account-wide project picker returns identities and titles, not item content.
#[cfg(test)]
mod tests;
use super::super::{
    instance::Target,
    invalid,
    manage::{graph_operation, node_id},
};
use super::views;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    time::{Duration, Instant},
};

const WHO: &str =
    "query RucaProjectPickerViewer{viewer{id login url projectsV2(first:1){totalCount}}}";
const PERSONAL: &str = "query RucaProjectPickerPersonal($after:String){viewer{id login url projectsV2(first:20,after:$after){nodes{id number title url owner{__typename ... on User{id login} ... on Organization{id login}}} pageInfo{hasNextPage endCursor}}}}";
const ORGS: &str = "query RucaProjectPickerOrganizations($after:String){viewer{id login url organizations(first:20,after:$after){pageInfo{hasNextPage endCursor} nodes{id login projectsV2(first:20){nodes{id number title url owner{__typename ... on Organization{id login} ... on User{id login}}}}}}}}";
#[derive(PartialEq, Eq)]
pub struct Viewer {
    id: String,
    login: String,
}
fn login(s: &str) -> bool {
    s.len() <= 100
        && s.bytes().next().is_some_and(|x| x.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn node(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| node_id(s))
}
fn viewer(data: &Value, host: &str) -> io::Result<Viewer> {
    let v = &data["viewer"];
    let id = node(&v["id"]).ok_or_else(|| invalid("Missing GitHub viewer identity"))?;
    let name = v["login"]
        .as_str()
        .filter(|s| login(s))
        .ok_or_else(|| invalid("Missing GitHub viewer login"))?;
    let raw = v["url"]
        .as_str()
        .ok_or_else(|| invalid("Missing GitHub viewer URL"))?;
    let url = reqwest::Url::parse(raw).map_err(|_| invalid("Invalid GitHub viewer URL"))?;
    if url.scheme() != "https"
        || url.authority() != host
        || !url.path().trim_matches('/').eq_ignore_ascii_case(name)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid("Unexpected GitHub viewer URL"));
    }
    Ok(Viewer {
        id: id.into(),
        login: name.to_ascii_lowercase(),
    })
}
pub(crate) fn pin(base: &str, host: &str, token: Option<&str>) -> io::Result<Viewer> {
    let data = graph_operation(base, WHO, Some("RucaProjectPickerViewer"), json!({}), token)?;
    if !data["viewer"]["projectsV2"]["totalCount"].is_u64() {
        return Err(invalid(
            "GitHub did not confirm access to the selected user's projects",
        ));
    }
    viewer(&data, host)
}
fn card(v: &Value, host: &str, organization: Option<(&str, &str)>) -> io::Result<Option<Value>> {
    let (Some(id), Some(number)) = (
        node(&v["id"]),
        v["number"]
            .as_u64()
            .filter(|n| (1..=i32::MAX as u64).contains(n)),
    ) else {
        return Ok(None);
    };
    let owner = &v["owner"];
    let name = owner["login"]
        .as_str()
        .filter(|s| login(s))
        .ok_or_else(|| invalid("Project has no identifiable GitHub owner"))?;
    let (kind, route) = match owner["__typename"].as_str() {
        Some("Organization") => ("organization", "orgs"),
        Some("User") => ("user", "users"),
        _ => return Err(invalid("Unrecognized GitHub project owner")),
    };
    let owner_id =
        node(&owner["id"]).ok_or_else(|| invalid("Missing GitHub project owner identity"))?;
    if organization.is_some_and(|(oid, n)| {
        oid != owner_id || !name.eq_ignore_ascii_case(n) || kind != "organization"
    }) {
        return Err(invalid(
            "GitHub returned a project belonging to another organization",
        ));
    }
    let raw = v["url"]
        .as_str()
        .ok_or_else(|| invalid("Missing GitHub project link"))?;
    let url = reqwest::Url::parse(raw).map_err(|_| invalid("Invalid GitHub project link"))?;
    if url.scheme() != "https"
        || url.authority() != host
        || url.query().is_some()
        || url.fragment().is_some()
        || !url
            .path()
            .trim_end_matches('/')
            .eq_ignore_ascii_case(&format!("/{route}/{name}/projects/{number}"))
    {
        return Err(invalid("GitHub returned a link to another project"));
    }
    let title = v["title"].as_str().unwrap_or_default();
    if title.len() > 4096 {
        return Err(invalid("GitHub project title exceeds its response limit"));
    }
    let source = organization
        .map(|(_, n)| format!("org:{n}"))
        .unwrap_or_else(|| "viewer".into());
    Ok(Some(
        json!({"id":id,"host":host,"owner":name,"ownerType":kind,"number":number,"title":title,"url":raw,"source":source}),
    ))
}
enum Section {
    Personal,
    Organizations,
}
struct Reader<'a, F> {
    base: &'a str,
    host: &'a str,
    token: Option<&'a str>,
    viewer: &'a Viewer,
    verify: F,
    until: Instant,
}
impl<F: Fn() -> io::Result<()>> Reader<'_, F> {
    fn read(&self, section: Section) -> io::Result<Vec<Value>> {
        let (doc, op, field, limit) = match section {
            Section::Personal => (PERSONAL, "RucaProjectPickerPersonal", "projectsV2", 40),
            Section::Organizations => (ORGS, "RucaProjectPickerOrganizations", "organizations", 20),
        };
        let mut out = Vec::new();
        let mut counted = 0;
        let mut after = None;
        let mut seen = BTreeSet::new();
        loop {
            (self.verify)()?;
            if Instant::now() >= self.until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let reply =
                graph_operation(self.base, doc, Some(op), json!({"after":after}), self.token)?;
            if viewer(&reply, self.host)? != *self.viewer {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The selected GitHub viewer changed during project discovery",
                ));
            }
            (self.verify)()?;
            let c = &reply["viewer"][field];
            let nodes = c["nodes"]
                .as_array()
                .filter(|a| a.len() <= 20)
                .ok_or_else(|| invalid("Incomplete GitHub project discovery page"))?;
            for v in nodes {
                if counted == limit {
                    break;
                }
                match section {
                    Section::Personal => {
                        if let Some(p) = card(v, self.host, None)? {
                            out.push(p);
                            counted += 1;
                        }
                    }
                    Section::Organizations => {
                        if v.is_null() {
                            continue;
                        }
                        let id = node(&v["id"])
                            .ok_or_else(|| invalid("Missing GitHub organization identity"))?;
                        let name = v["login"]
                            .as_str()
                            .filter(|s| login(s))
                            .ok_or_else(|| invalid("Missing GitHub organization login"))?;
                        counted += 1;
                        let rows = v["projectsV2"]["nodes"]
                            .as_array()
                            .filter(|a| a.len() <= 20)
                            .ok_or_else(|| invalid("Missing GitHub organization project page"))?;
                        for r in rows {
                            if let Some(p) = card(r, self.host, Some((id, name)))? {
                                out.push(p);
                            }
                        }
                    }
                }
            }
            if counted == limit || c["pageInfo"]["hasNextPage"] == false {
                return Ok(out);
            }
            let cursor = c["pageInfo"]["endCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 8192 && !s.chars().any(char::is_control))
                .ok_or_else(|| invalid("Missing GitHub discovery cursor"))?;
            if c["pageInfo"]["hasNextPage"] != true
                || seen.len() >= 39
                || !seen.insert(cursor.to_owned())
            {
                return Err(invalid(
                    "Incomplete or repeated GitHub project discovery page",
                ));
            }
            after = Some(cursor.to_owned());
        }
    }
}
fn provider_failure(error: &io::Error) -> bool {
    // A provider can refuse organization queries while allowing personal ones; a changed
    // viewer, local approval, foreign project or malformed page invalidates this read.
    error.get_ref().is_some_and(|cause| {
        cause.is::<crate::github::manage::GraphFailure>()
            || cause.is::<crate::github::HttpFailure>()
            || cause.is::<reqwest::Error>()
    }) || error.kind() == io::ErrorKind::TimedOut
}
pub(crate) fn list_at(
    base: &str,
    host: &str,
    token: Option<&str>,
    pinned: Option<&Viewer>,
    verify: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    verify()?;
    let now;
    let viewer = match pinned {
        Some(p) => p,
        None => {
            now = pin(base, host, token)?;
            &now
        }
    };
    let r = Reader {
        base,
        host,
        token,
        viewer,
        verify,
        until: Instant::now() + Duration::from_secs(90),
    };
    let mut projects = r.read(Section::Personal)?;
    let mut result = json!({"ok":true});
    match r.read(Section::Organizations) {
        Ok(others) => projects.extend(others),
        Err(e) if !provider_failure(&e) => return Err(e),
        Err(e) => {
            // An organization query may fail even when the personal projects are visible.
            // Fetch them under the still-approved account again before returning a partial picker.
            (r.verify)()?;
            projects = r.read(Section::Personal)?;
            result["partialFailures"] =
                json!([{"owner":"*","message":views::failure(e)["error"]["message"]}]);
        }
    }
    (r.verify)()?;
    result["projects"] = projects.into();
    if serde_json::to_vec(&result)?.len() > 4 * 1024 * 1024 - 4096 {
        return Err(invalid(
            "GitHub project discovery exceeds the paired response limit",
        ));
    }
    Ok(result)
}
pub fn run(path: &Path) -> io::Result<Value> {
    let selected = Target::selection(path)?;
    let h = selected
        .target
        .web
        .strip_prefix("https://")
        .ok_or_else(|| invalid("Missing selected GitHub instance"))?;
    let result = list_at(
        &selected.target.base,
        h,
        selected.token.as_deref(),
        None,
        || {
            if Target::selection(path)? == selected {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Selected account or checkout changed",
                ))
            }
        },
    );
    Ok(result.unwrap_or_else(views::failure))
}
