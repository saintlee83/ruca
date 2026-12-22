//! Only allowlisted display fields survive parsing. No command, URL, header,
//! argument, credential handle, workspace key or variable is retained.
use super::{Fault, LIMIT, Value, document, json};
use std::collections::BTreeSet;
use url::Url;
use uuid::Uuid;

type Issue = &'static str;
const BAD: Issue = "invalid-definition";
const UNSUPPORTED: Issue = "unsupported-definition";
const AGENTS: [&str; 4] = ["grok", "cursor", "droid", "antigravity"];

pub(super) fn identifier(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
pub(super) fn label(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 64
        || !s.as_bytes()[0].is_ascii_alphanumeric()
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return false;
    }
    let name = s.to_ascii_lowercase();
    ![
        "sk-",
        "sk_",
        "ghp_",
        "github_pat_",
        "gho_",
        "ghs_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "akia",
        "aiza",
        "eyj",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        && !s
            .split(['-', '_'])
            .any(|word| word.len() >= 32 && word.bytes().any(|b| b.is_ascii_digit()))
}
fn string(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| s.len() <= 4096 && !s.contains('\0'))
}
fn string_fields(v: &Value, headers: bool) -> bool {
    let mut seen = BTreeSet::new();
    v.as_object().is_some_and(|obj| {
        obj.len() <= 64
            && obj.iter().all(|(k, v)| {
                let valid = if headers {
                    k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_\x60|~-".contains(&b))
                        && seen.insert(k.to_ascii_lowercase())
                        && v.as_str().is_some_and(|v| !v.contains(['\r', '\n']))
                } else {
                    !k.as_bytes()[0].is_ascii_digit()
                        && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                };
                valid && string(v)
            })
    })
}
fn restrictions(v: &Value) -> Result<bool, Issue> {
    let fields = v.as_object().ok_or(BAD)?;
    if fields.len() != 3 {
        return Err(BAD);
    }
    let later = v["later"].as_bool().ok_or(BAD)?;
    let mut keys = BTreeSet::new();
    for k in ["on", "off"] {
        for item in v[k].as_array().ok_or(BAD)? {
            let key = item.as_str().ok_or(BAD)?;
            if key.is_empty()
                || key.len() > 512
                || key.contains("::")
                || key.starts_with("worktree:")
                || !keys.insert(key)
            {
                return Err(BAD);
            }
        }
    }
    Ok(!later || !keys.is_empty())
}

/// The safe projection is constructed from scratch, including for a paste.
pub(super) struct Item {
    pub name: String,
    transport: &'static str,
    detail: &'static str,
    arguments: usize,
    enabled: bool,
    shared: bool,
    restricted: bool,
    agents: Vec<String>,
}
impl Item {
    pub(super) fn parse(name: &str, value: &Value) -> Result<Self, Issue> {
        if !label(name) {
            return Err("invalid-name");
        }
        let obj = value.as_object().ok_or(BAD)?;
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "name"
                    | "id"
                    | "url"
                    | "serverUrl"
                    | "httpUrl"
                    | "command"
                    | "args"
                    | "env"
                    | "headers"
                    | "credential"
                    | "type"
                    | "transport"
                    | "enabled"
                    | "disabled"
                    | "timeout"
                    | "description"
                    | "sharedProcess"
                    | "agentsOff"
                    | "workspaces"
            )
        }) {
            return Err(UNSUPPORTED);
        }
        if obj.get("name").is_some_and(|v| v != name)
            || ["enabled", "disabled", "sharedProcess"]
                .iter()
                .any(|k| obj.get(*k).is_some_and(|v| !v.is_boolean()))
            || ["id", "credential"].iter().any(|k| {
                obj.get(*k)
                    .is_some_and(|v| !v.as_str().is_some_and(identifier))
            })
            || obj.get("description").is_some_and(|v| !string(v))
            || obj.get("timeout").is_some_and(|v| !v.is_u64())
            || obj.contains_key("enabled") && obj.contains_key("disabled")
        {
            return Err(BAD);
        }
        let enabled = value["enabled"] != false && value["disabled"] != true;
        let shared = value["sharedProcess"] == true;
        let mut agents = Vec::new();
        if let Some(off) = obj.get("agentsOff") {
            for agent in off.as_array().ok_or(BAD)? {
                let a = agent.as_str().ok_or(BAD)?;
                if !matches!(
                    a,
                    "claude"
                        | "codex"
                        | "opencode"
                        | "opencode2"
                        | "copilot"
                        | "pi"
                        | "amp"
                        | "grok"
                        | "cursor"
                        | "droid"
                        | "antigravity"
                ) {
                    return Err(UNSUPPORTED);
                }
                if !agents.contains(&a.to_owned()) {
                    agents.push(a.to_owned())
                }
            }
        }
        let restricted = obj
            .get("workspaces")
            .map(restrictions)
            .transpose()?
            .unwrap_or_default();
        let entries = ["url", "serverUrl", "httpUrl", "command"]
            .into_iter()
            .filter_map(|key| obj.get(key).map(|val| (key, val)))
            .collect::<Vec<_>>();
        let [(key, raw)] = entries.as_slice() else {
            return Err("missing-or-ambiguous-transport");
        };
        let literal = raw
            .as_str()
            .filter(|s| !s.is_empty() && *s == s.trim() && !s.chars().any(char::is_control))
            .ok_or(BAD)?;
        let command = *key == "command";
        for tag in ["type", "transport"].into_iter().filter_map(|k| obj.get(k)) {
            let valid = if command {
                tag == "stdio" || tag == "command"
            } else {
                matches!(
                    tag.as_str(),
                    Some("http" | "streamable-http" | "streamableHttp" | "streamable_http")
                )
            };
            if !valid {
                return Err(UNSUPPORTED);
            }
        }
        let (transport, detail, arguments) = if command {
            if literal.len() > 1024
                || obj.contains_key("headers")
                || obj.contains_key("credential")
                || obj.get("env").is_some_and(|env| !string_fields(env, false))
            {
                return Err(BAD);
            }
            let args = obj
                .get("args")
                .map(|v| v.as_array().ok_or(BAD))
                .transpose()?;
            if args.is_some_and(|a| a.len() > 64 || !a.iter().all(string)) {
                return Err(BAD);
            }
            (
                "command",
                "Standard input/output command",
                args.map_or(0, Vec::len),
            )
        } else {
            if obj.contains_key("env")
                || obj.contains_key("args")
                || shared
                || obj.get("headers").is_some_and(|v| !string_fields(v, true))
            {
                return Err(BAD);
            }
            let url = Url::parse(literal).map_err(|_| "invalid-address")?;
            if literal.len() > 2048
                || literal.contains('\\')
                || literal.chars().any(char::is_whitespace)
                || literal
                    .split_once("://")
                    .is_none_or(|(_, tail)| tail.starts_with('/'))
                || !matches!(url.scheme(), "http" | "https")
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port() == Some(0)
            {
                return Err("invalid-address");
            }
            (
                "http",
                if url.scheme() == "https" {
                    "HTTPS endpoint"
                } else {
                    "HTTP endpoint"
                },
                0,
            )
        };
        Ok(Self {
            name: name.into(),
            transport,
            detail,
            arguments,
            enabled,
            shared,
            restricted,
            agents,
        })
    }
    pub(super) fn summary(&self) -> Value {
        json!({"name":self.name,"transport":self.transport,"detail":self.detail})
    }
    fn view(&self) -> Value {
        let mut v = self.summary();
        v["enabled"] = self.enabled.into();
        v["agentsOff"] = json!(self.agents);
        v["sharedProcess"] = self.shared.into();
        v["workspaceRestricted"] = self.restricted.into();
        if self.transport == "command" {
            v["argumentCount"] = self.arguments.into();
        }
        v
    }
}

#[derive(Default)]
pub(super) struct Inventory {
    servers: Vec<(String, Value)>,
    problems: Vec<Value>,
    files: BTreeSet<String>,
}
impl Inventory {
    pub(super) fn add(&mut self, user: bool, raw: Option<&[u8]>) -> Result<(), Fault> {
        let Some(raw) = raw else { return Ok(()) };
        let scope = if user { "user" } else { "workspace" };
        let source = Uuid::new_v4().to_string();
        let parsed = document::parse(raw).and_then(|document| {
            let root = document.value.as_object().ok_or("invalid-document")?;
            let mut entries = Vec::new();
            if user {
                let rows = document.value["servers"]
                    .as_array()
                    .ok_or("invalid-document")?;
                if let Some(v) = root.get("agentFiles") {
                    for (key, value) in v.as_object().ok_or("invalid-agent-files")? {
                        if !value.is_boolean() {
                            return Err("invalid-agent-files");
                        }
                        if AGENTS.contains(&key.as_str()) && value == true {
                            self.files.insert(key.clone());
                        }
                    }
                }
                for row in rows {
                    entries.push((row["name"].as_str().unwrap_or_default(), row));
                }
            } else {
                let map = match (root.get("servers"), root.get("mcpServers")) {
                    (Some(v), None) | (None, Some(v)) => v.as_object().ok_or("invalid-document")?,
                    _ => return Err("invalid-document"),
                };
                for name in &document.names {
                    entries.push((name.as_str(), map.get(name).ok_or("invalid-document")?));
                }
            }
            if entries.len() > 128 {
                return Err("entry-limit");
            }
            let mut names = BTreeSet::new();
            let mut ids = BTreeSet::new();
            let mut out = Vec::new();
            for (name, entry) in entries {
                if !names.insert(name) {
                    return Err("duplicate-name");
                }
                if let Some(id) = entry["id"].as_str()
                    && !ids.insert(id)
                {
                    return Err("duplicate-id");
                }
                out.push(Item::parse(name, entry));
            }
            Ok(out)
        });
        let rows = match parsed {
            Ok(rows) => rows,
            Err(kind) => {
                self.problems
                    .push(json!({"scope":scope,"sourceId":source,"kind":kind}));
                return Ok(());
            }
        };
        if self.servers.len() + self.problems.len() + rows.len() > 512 {
            return Err(LIMIT);
        }
        for (i, row) in rows.into_iter().enumerate() {
            match row {
                Ok(item) => {
                    let mut value = item.view();
                    value["scope"] = scope.into();
                    value["sourceId"] = source.clone().into();
                    value["id"] = Uuid::new_v4().to_string().into();
                    let version = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
                    self.servers.push((version, value));
                }
                Err(kind) => self
                    .problems
                    .push(json!({"scope":scope,"sourceId":source,"kind":kind,"entry":i+1})),
            }
        }
        Ok(())
    }
    pub(super) fn list(&self) -> Value {
        let rows = self.servers.iter().map(|(_, v)| v).collect::<Vec<_>>();
        let files = AGENTS
            .into_iter()
            .map(|a| (a.to_owned(), Value::Bool(self.files.contains(a))))
            .collect::<serde_json::Map<_, _>>();
        json!({"servers":rows,"agentFiles":files,"complete":self.problems.is_empty(),"problemCount":self.problems.len(),"redacted":true,"readOnly":true})
    }
    pub(super) fn details(&self, id: &str) -> Result<Value, Fault> {
        let (version, server) = self.servers.iter().find(|(_, s)| s["id"] == id).ok_or((
            "mcp_server_gone",
            "This server is not in the current approved inventory",
        ))?;
        Ok(json!({"id":id,"version":version,"server":server,"readOnly":true,"redacted":true}))
    }
    pub(super) fn names(&self) -> Result<BTreeSet<String>, Fault> {
        if !self.problems.is_empty() {
            return Err((
                "mcp_inventory_incomplete",
                "Resolve the local configuration problems before checking name collisions",
            ));
        }
        Ok(self
            .servers
            .iter()
            .filter_map(|(_, row)| row["name"].as_str().map(str::to_owned))
            .collect())
    }
    pub(super) fn problems(&self) -> Value {
        json!({"kind":"local-configuration","runtimeChecked":false,"problems":self.problems})
    }
}
