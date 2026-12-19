//! Project the existing read-only discovery calls into a bounded runtime
//! view. No caller-selected API address, execution or account mutation.
use super::*;
use serde_json::json;
use std::collections::BTreeSet;

pub struct Binding(HeaderValue);
pub enum Read<'a> {
    Apps(Option<&'a str>, Page<'a>),
    App(&'a str, Option<&'a str>, Page<'a>),
    Tool(&'a str),
    Accounts(&'a str, Page<'a>),
}
impl Binding {
    pub fn capture(key: &str) -> io::Result<Self> {
        Ok(Self(Composio::new(key)?.key))
    }
    pub fn read(&self, request: Read<'_>) -> io::Result<Value> {
        let api = Composio {
            key: self.0.clone(),
            origin: Url::parse("https://backend.composio.dev/api/v3").unwrap(),
            client: api::client()?,
        };
        api.read_for_runtime(request)
    }
}
fn slug(raw: &Value) -> io::Result<&str> {
    tool_slug(raw["slug"].as_str().unwrap_or_default())
}
fn entry(raw: &Value, app: Option<&str>, tool: bool) -> io::Result<Value> {
    let name = slug(raw)?;
    let mut item = json!({"slug":name});
    if tool {
        let toolkit = slug(&raw["toolkit"])?;
        if app.is_some_and(|selected| toolkit != selected) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        item["app"] = toolkit.into();
    }
    if let Some(label) = raw["name"].as_str() {
        item["name"] = text(label, 256)?.into();
    }
    if let Some(description) = raw["description"].as_str().filter(|v| !v.is_empty()) {
        if description.len() > 4096 || description.contains('\0') {
            return Err(invalid("Invalid Composio description"));
        }
        item["description"] = description.into();
    }
    Ok(item)
}
fn project(list: Listing<Value>, app: Option<&str>) -> io::Result<Value> {
    let mut seen = BTreeSet::new();
    let mut entries = Vec::new();
    for raw in &list.items {
        if !seen.insert(slug(raw)?) {
            return Err(invalid("Duplicate Composio entry"));
        }
        entries.push(entry(raw, app, app.is_some())?);
    }
    Ok(json!({"items":entries,"next":list.next_cursor}))
}
fn contains(data: &Value, key: &str) -> bool {
    match data {
        Value::String(s) => s.contains(key),
        Value::Object(row) => row.values().any(|v| contains(v, key)),
        Value::Array(rows) => rows.iter().any(|v| contains(v, key)),
        _ => false,
    }
}
impl Composio {
    pub(super) fn read_for_runtime(&self, request: Read<'_>) -> io::Result<Value> {
        let data = match request {
            Read::Apps(search, page) => project(self.toolkits(search, page)?, None)?,
            Read::App(app, query, page) => project(self.tools(query, Some(app), page)?, Some(app))?,
            Read::Tool(name) => entry(&self.tool(name)?, None, true)?,
            Read::Accounts(user, page) => {
                let result = self.connections(user, page)?;
                let mut items = Vec::new();
                for row in result.items {
                    let status = tool_slug(&row.status)?;
                    let app = tool_slug(&row.toolkit.slug)?;
                    items.push(json!({"app":app,"status":status}));
                }
                json!({"items":items,"next":result.next_cursor})
            }
        };
        let key = self
            .key
            .to_str()
            .map_err(|_| invalid("Invalid Composio project key"))?;
        if contains(&data, key) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if serde_json::to_vec(&data)?.len() > 1024 * 1024 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        Ok(data)
    }
}
