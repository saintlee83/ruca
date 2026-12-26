//! Project-scoped view configuration and filtered items. All requests recheck the approved identity.
mod rows;
#[cfg(test)]
mod tests;
use super::{
    Identity, Page, Reader, Request, Target, Value, failure, invalid, io, json, node_id,
    selected_page,
};
use crate::github::{
    manage::{graph_data, graph_request},
    read_json,
};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Selector {
    pub view_id: Option<String>,
    pub view_number: Option<u32>,
    pub view_name: Option<String>,
    pub query_override: Option<String>,
}
const CONFIG: &str = include_str!("table/config.graphql");
const FIELDS: &str = include_str!("table/fields.graphql");
const ITEMS: &str = include_str!("table/items.graphql");
const VALUE_FIELD: &str =
    "fragment ValueField on ProjectV2FieldConfiguration{... on ProjectV2FieldCommon{id name}}";
const OPTIONAL: [(&str, &str, &str); 4] = [
    (
        "__VERTICAL__",
        "verticalGroupByFields",
        "verticalGroupByFields(first:10){nodes{...ViewField}}",
    ),
    ("__PARENT__", "parent", "parent{number title url}"),
    (
        "__PROGRESS__",
        "subIssuesSummary",
        "subIssuesSummary{completed total percentCompleted}",
    ),
    (
        "__LINKED__",
        "pullRequests",
        "... on ProjectV2ItemFieldPullRequestValue{pullRequests(first:10){totalCount nodes{number title url}}}",
    ),
];
fn optional_schema_field(
    e: &Value,
    selection: &str,
    omitted: &BTreeSet<&str>,
) -> Option<&'static str> {
    let msg = e["message"].as_str().unwrap_or_default();
    let code = e["extensions"]["code"]
        .as_str()
        .or(e["type"].as_str())
        .unwrap_or_default()
        .to_ascii_uppercase();
    let standard = matches!(
        code.as_str(),
        "UNDEFINEDFIELD"
            | "UNDEFINEDTYPE"
            | "FIELDNOTFOUND"
            | "FIELDERRORS"
            | "GRAPHQL_VALIDATION_FAILED"
    );
    let missing = [
        "unknown field",
        "cannot query field",
        "doesn't exist",
        "does not exist",
        "no such type",
        "unknown type",
    ]
    .iter()
    .any(|s| msg.to_ascii_lowercase().contains(s));
    if !(standard || code.is_empty() && missing) {
        return None;
    }
    OPTIONAL
        .iter()
        .find(|(marker, field, _)| {
            if !selection.contains(marker) || omitted.contains(field) {
                return false;
            }
            let matches = |name: &str| {
                e["extensions"]["fieldName"] == name
                    || e["extensions"]["typeName"] == name
                    || e["path"]
                        .as_array()
                        .and_then(|p| p.last())
                        .and_then(Value::as_str)
                        == Some(name)
                    || missing
                        && msg
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .any(|w| w == name)
            };
            matches(field)
                || *marker == "__LINKED__" && matches("ProjectV2ItemFieldPullRequestValue")
        })
        .map(|v| v.1)
}
const RESPONSE_BYTES: usize = 4 * 1024 * 1024 - 4096;
fn drift(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn error(kind: &str, reason: Option<&str>, message: &str) -> Value {
    let mut e = json!({"type":kind,"message":message});
    if let Some(r) = reason {
        e["reason"] = r.into();
    }
    json!({"ok":false,"error":e})
}
pub(super) fn next(connection: &Value, seen: &mut BTreeSet<String>) -> io::Result<Option<String>> {
    match connection["pageInfo"]["hasNextPage"].as_bool() {
        Some(false) => Ok(None),
        Some(true) => {
            let c = connection["pageInfo"]["endCursor"]
                .as_str()
                .filter(|c| !c.is_empty() && c.len() <= 8192 && !c.chars().any(char::is_control))
                .ok_or_else(|| drift("Missing GitHub page cursor"))?;
            if !seen.insert(c.into()) {
                return Err(drift("GitHub repeated a page cursor"));
            }
            Ok(Some(c.into()))
        }
        None => Err(drift("Incomplete GitHub pagination")),
    }
}
pub(super) fn nodes(connection: &Value, limit: usize) -> io::Result<&Vec<Value>> {
    connection["nodes"]
        .as_array()
        .filter(|a| a.len() <= limit)
        .ok_or_else(|| drift("Invalid GitHub project page"))
}
impl Selector {
    fn validate(&self) -> io::Result<()> {
        if self.view_id.as_deref().is_some_and(|s| !node_id(s))
            || self
                .view_number
                .is_some_and(|n| !(1..=i32::MAX as u32).contains(&n))
            || self
                .view_name
                .as_deref()
                .is_some_and(|s| s.len() > 4096 || s.chars().any(char::is_control))
        {
            return Err(invalid("Invalid GitHub view selector"));
        }
        super::super::bounded_query(self.query_override.as_deref())?;
        Ok(())
    }
    fn default_view(&self) -> bool {
        self.view_id.is_none() && self.view_number.is_none() && self.view_name.is_none()
    }
    fn rank(&self, v: &Value) -> u8 {
        if self.view_id.as_ref().is_some_and(|x| v["id"] == *x) {
            4
        } else if self.view_number.is_some_and(|n| v["number"] == n) {
            3
        } else if self
            .view_name
            .as_deref()
            .is_some_and(|x| !x.is_empty() && v["name"] == x)
        {
            2
        } else if self.default_view() && v["layout"] == "TABLE_LAYOUT" {
            1
        } else {
            0
        }
    }
}
struct Read<'a, F> {
    base: &'a str,
    token: Option<&'a str>,
    req: &'a Request,
    pin: &'a Identity,
    verify: F,
    until: Instant,
    remaining: usize,
    omit: BTreeSet<&'static str>,
    /// The token has the scopes GitHub lists, and none of them lets it edit projects.
    read_only: bool,
}
impl<F: Fn() -> io::Result<()>> Read<'_, F> {
    fn fetch(
        &mut self,
        op: &str,
        args: &str,
        selection: &str,
        fragments: &str,
        mut vars: Value,
    ) -> io::Result<Page> {
        // An omitted search filter is identical to an empty one, and works on GHES schemas
        // predating the ProjectV2.items(query:) argument. Never broaden a nonempty search.
        let omit_filter = vars.get("filter").is_some_and(|v| v == "");
        let mut args = args.to_owned();
        let mut selection = selection.to_owned();
        if omit_filter {
            vars.as_object_mut().unwrap().remove("filter");
            args = args.replace(",$filter:String!", "");
            selection = selection.replace(",query:$filter", "");
        }
        vars["owner"] = json!(self.req.owner);
        vars["number"] = self.req.number.into();
        loop {
            (self.verify)()?;
            if self.remaining == 0 || Instant::now() >= self.until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.remaining -= 1;
            let mut fields = selection.to_owned();
            for (marker, field, query) in OPTIONAL {
                fields = fields.replace(marker, if self.omit.contains(field) { "" } else { query });
            }
            let document = format!(
                "query {op}($owner:String!,$number:Int!{args}){{viewer{{id}} repositoryOwner(login:$owner){{__typename id login ... on ProjectV2Owner{{projectV2(number:$number){{id number title url {fields}}}}}}}}} {fragments}"
            );
            let response = graph_request(self.base, &document, Some(op), vars.clone(), self.token)?;
            // GitHub leaves this header out for fine-grained and app tokens.
            if let Some(scopes) = response.headers().get("x-oauth-scopes") {
                let mut scopes = scopes.to_str().unwrap_or_default().split(',');
                self.read_only = !scopes.any(|scope| scope.trim() == "project");
            }
            let raw: Value = read_json(response)?;
            (self.verify)()?;
            if let Some(errors) = raw["errors"].as_array().filter(|a| !a.is_empty()) {
                if vars.get("filter").is_some()
                    && errors.iter().all(|e| {
                        let code = e["extensions"]["code"].as_str();
                        let message = e["message"].as_str().unwrap_or_default();
                        matches!(
                            code,
                            Some("argumentNotAccepted" | "GRAPHQL_VALIDATION_FAILED")
                        ) && ((e["extensions"]["argumentName"] == "query"
                            && e["extensions"]["name"] == "items")
                            || message
                                .contains("Unknown argument 'query' on field 'ProjectV2.items'")
                            || message.contains("Field 'items' doesn't accept argument 'query'"))
                    })
                {
                    return Err(drift(
                        "This GitHub instance does not support filtering ProjectV2 items",
                    ));
                }
                // Retry only a schema error naming a known field actually selected in this query.
                let unsupported = errors
                    .iter()
                    .map(|e| optional_schema_field(e, &selection, &self.omit))
                    .collect::<Option<Vec<_>>>();
                if let Some(fields) = unsupported {
                    self.omit.extend(fields);
                    continue;
                }
            }
            let p = selected_page(self.req, graph_data(raw)?)?;
            if p.identity != *self.pin {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The GitHub project identity or viewer changed",
                ));
            }
            return Ok(p);
        }
    }
    fn select_view(&mut self, s: &Selector) -> io::Result<Option<Value>> {
        let mut seen = BTreeSet::new();
        let mut after = None;
        let mut fallback = None;
        loop {
            let p=self.fetch("RucaTableViews",",$after:String","views(first:20,after:$after){nodes{id number name layout} pageInfo{hasNextPage endCursor}}","",json!({"after":after}))?;
            let conn = &p.project["views"];
            let mut best = None;
            let mut rank = 0;
            for v in nodes(conn, 20)? {
                let r = s.rank(v);
                if r > rank {
                    best = Some(v.clone());
                    rank = r;
                }
                if s.default_view()
                    && matches!(
                        v["layout"].as_str(),
                        Some("ROADMAP_LAYOUT" | "BOARD_LAYOUT")
                    )
                    && fallback.as_ref().is_none_or(|old: &Value| {
                        old["layout"] == "BOARD_LAYOUT" && v["layout"] == "ROADMAP_LAYOUT"
                    })
                {
                    fallback = Some(v.clone());
                }
            }
            if best.is_some() {
                return Ok(best);
            }
            after = next(conn, &mut seen)?;
            if after.is_none() {
                return Ok(fallback);
            }
        }
    }
    fn config(&mut self, v: &Value) -> io::Result<(Value, Value)> {
        let num = v["number"]
            .as_u64()
            .filter(|n| (1..=i32::MAX as u64).contains(n))
            .ok_or_else(|| drift("Missing selected view number"))?;
        let mut after = None;
        let mut seen = BTreeSet::new();
        let mut selected: Option<Value> = None;
        let mut additional = Vec::new();
        let mut config_bytes = 0;
        loop {
            let page = self.fetch(
                "RucaTableConfig",
                ",$view:Int!,$after:String",
                CONFIG,
                FIELDS,
                json!({"view":num,"after":after}),
            )?;
            let raw = &page.project["view"];
            if raw["id"] != v["id"] || raw["number"] != num || raw["layout"] != v["layout"] {
                return Err(invalid("Selected GitHub view changed"));
            }
            if raw["project"]["id"] != self.pin.project {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The view belongs to a different GitHub project",
                ));
            }
            let config = rows::view(raw)?;
            config_bytes += serde_json::to_vec(if selected.is_some() {
                &config["fields"]
            } else {
                &config
            })?
            .len();
            if config_bytes > RESPONSE_BYTES {
                return Err(invalid(
                    "GitHub project configuration exceeds the response limit",
                ));
            }
            if let Some(first) = &selected {
                if first["name"] != config["name"] || first["filter"] != config["filter"] {
                    return Err(invalid("GitHub view changed during field pagination"));
                }
                additional.extend(rows::fields(&raw["fields"]));
            } else {
                selected = Some(config);
            }
            nodes(&raw["fields"], 50)?;
            if additional.len() > 4096 {
                return Err(invalid("GitHub view has too many fields"));
            }
            after = next(&raw["fields"], &mut seen)?;
            if after.is_none() {
                let mut result = selected.unwrap();
                result["fields"].as_array_mut().unwrap().extend(additional);
                let project = json!({"id":page.project["id"],"host":self.req.host,"owner":self.req.owner,"ownerType":page.owner_type,"number":self.req.number,"title":page.project["title"].as_str().unwrap_or_default(),"url":page.project["url"].as_str().unwrap_or_default(),
                    "editable":page.project["viewerCanUpdate"] == true && page.project["closed"] == false && !self.read_only});
                return Ok((project, result));
            }
        }
    }
    fn table(&mut self, s: &Selector) -> io::Result<Value> {
        let Some(v) = self.select_view(s)? else {
            return Ok(error(
                "not_found",
                Some("view_not_found"),
                "Could not find the selected view.",
            ));
        };
        let (project, view) = self.config(&v)?;
        let q = s
            .query_override
            .as_deref()
            .or(view["filter"].as_str())
            .unwrap_or_default();
        super::super::bounded_query(Some(q))?;
        let q = if q.trim().is_empty() { "" } else { q };
        if !matches!(
            view["layout"].as_str(),
            Some("TABLE_LAYOUT" | "BOARD_LAYOUT" | "ROADMAP_LAYOUT")
        ) {
            let mut result = error(
                "unsupported_layout",
                None,
                "This project view layout is unsupported.",
            );
            let count = self.fetch(
                "RucaTableCount",
                ",$filter:String!",
                "items(first:1,query:$filter){totalCount}",
                "",
                json!({"filter":q}),
            );
            match count {
                Ok(page) => {
                    if let Some(n) = page.project["items"]["totalCount"].as_u64() {
                        result["totalCount"] = n.into();
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                    ) =>
                {
                    return Err(e);
                }
                Err(_) => {}
            }
            return Ok(result);
        }
        let mut after = None;
        let mut seen = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut count = None;
        let mut item_slots = 0;
        let mut rows = Vec::new();
        let mut bytes = serde_json::to_vec(&view)?.len() + serde_json::to_vec(&project)?.len();
        if bytes > RESPONSE_BYTES {
            return Ok(error(
                "too_large",
                None,
                "The selected project configuration exceeds the response limit.",
            ));
        }
        loop {
            let p = self.fetch(
                "RucaTableItems",
                ",$filter:String!,$after:String",
                ITEMS,
                VALUE_FIELD,
                json!({"filter":q,"after":after}),
            )?;
            let c = &p.project["items"];
            let n = c["totalCount"]
                .as_u64()
                .ok_or_else(|| drift("Missing GitHub item count"))?;
            if n > 500 {
                let mut e = error(
                    "too_large",
                    None,
                    "The selected project view exceeds 500 items.",
                );
                e["totalCount"] = n.into();
                return Ok(e);
            }
            if count.replace(n).is_some_and(|old| old != n) {
                return Err(invalid("GitHub item count changed during pagination"));
            }
            let page = nodes(c, 100)?;
            item_slots += page.len() as u64;
            if item_slots > n {
                return Err(drift("GitHub returned more items than its total count"));
            }
            for item in page.iter().filter(|v| !v.is_null()) {
                if item["project"]["id"] != self.pin.project {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "The item belongs to a different GitHub project",
                    ));
                }
                let row = rows::row(item, rows.len())?;
                if !ids.insert(row["id"].as_str().unwrap().to_owned()) || rows.len() >= n as usize {
                    return Err(drift("GitHub item order changed during pagination"));
                }
                bytes += serde_json::to_vec(&row)?.len() + 1;
                if bytes > RESPONSE_BYTES {
                    return Ok(error(
                        "too_large",
                        None,
                        "The selected project view exceeds the response limit.",
                    ));
                }
                rows.push(row);
            }
            after = next(c, &mut seen)?;
            if after.is_none() {
                if item_slots != n {
                    return Err(drift(
                        "GitHub ended pagination before the item count was reached",
                    ));
                }
                return Ok(
                    json!({"ok":true,"data":{"project":project,"selectedView":view,"rows":rows,"totalCount":n,"parentFieldDropped":self.omit.contains("parent")}}),
                );
            }
        }
    }
}
pub(crate) fn read_at(
    base: &str,
    token: Option<&str>,
    req: &Request,
    expected: Option<&Identity>,
    s: &Selector,
    verify: impl Fn() -> io::Result<()>,
) -> io::Result<Value> {
    s.validate()?;
    verify()?;
    let pinned;
    let pin = match expected {
        Some(p) => p,
        None => {
            pinned = super::pin(base, token, req)?;
            &pinned
        }
    };
    let mut read = Read {
        base,
        token,
        req,
        pin,
        verify,
        until: Instant::now() + Duration::from_secs(85),
        remaining: 256,
        omit: BTreeSet::new(),
        read_only: false,
    };
    let r = read.table(s)?;
    (read.verify)()?;
    Ok(r)
}
pub fn run(
    path: &Path,
    owner: Option<&str>,
    owner_type: &str,
    number: u32,
    selector: &Selector,
) -> io::Result<(Value, Reader)> {
    let sel = Target::selection(path)?;
    let result = (|| {
        let host = sel
            .target
            .web
            .strip_prefix("https://")
            .ok_or_else(|| invalid("Missing selected instance"))?;
        let default = sel.target.slug.split('/').next().unwrap_or_default();
        let req = Request::list(owner.unwrap_or(default), owner_type, number, Some(host))?;
        read_at(
            &sel.target.base,
            sel.token.as_deref(),
            &req,
            None,
            selector,
            || {
                if Target::selection(path)? == sel {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "GitHub account or checkout changed",
                    ))
                }
            },
        )
    })();
    let reply = result.unwrap_or_else(failure);
    Ok((reply, Reader(Arc::new(sel))))
}
