//! Read-only projection of a registered checkout's shared setup and archive configuration.
use crate::{
    ProjectKind, Store, invalid,
    repo_hooks::read_single_config,
    setup_imports::{bounded_yaml, checkout_root},
};
use cap_std::fs::Dir;
use serde_json::{Value, json};
use serde_yaml_ng::Value as Yaml;
use sha2::{Digest, Sha256};
use std::{io, path::Path};

#[cfg(feature = "hook-sources")]
pub mod source;

const CONFIG: &str = "orca.yaml";
const FILE_LIMIT: usize = 256 * 1024;

fn field(node: &Yaml) -> Option<&str> {
    node.as_str()
        .filter(|s| s.len() <= 64 * 1024 && !s.contains('\0'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn tabs(node: &Yaml, kind: ProjectKind) -> Vec<Value> {
    if kind == ProjectKind::Folder {
        return vec![];
    }
    node.as_sequence()
        .filter(|tabs| tabs.len() <= 256)
        .into_iter()
        .flatten()
        .filter_map(|tab| {
            let mut row = json!({});
            for key in ["title", "command", "color"] {
                if let Some(text) = field(&tab[key]) {
                    if key == "color"
                        && !(matches!(text.len(), 4 | 7)
                            && text.starts_with('#')
                            && text[1..].bytes().all(|b| b.is_ascii_hexdigit()))
                    {
                        continue;
                    }
                    row[key] = text.into();
                }
            }
            (!row.as_object()?.is_empty()).then_some(row)
        })
        .collect()
}
fn trust(content: &str) -> Value {
    json!({"contentHash":format!("{:x}",Sha256::digest(content.as_bytes())),"scriptContent":content})
}
fn empty(check: bool) -> Value {
    if check {
        json!({"status":"ok","hasHooks":false,"hooks":null,"mayNeedUpdate":false})
    } else {
        json!({"hasHooksFile":false,"hooks":null,"setupRunPolicy":"ask","source":null,"setupConfig":null,"archiveTrust":null})
    }
}
/// A stopped or unverifiable WSL distribution must be described without opening its UNC path.
pub fn unavailable(check: bool, distro: &str, reason: &str) -> Value {
    let mut result = empty(check);
    result["status"] = "error".into();
    result["unavailable"] = reason.into();
    result["refusedWslDistro"] = distro.into();
    result
}

pub fn at(root: &Dir, kind: ProjectKind, check: bool) -> io::Result<Value> {
    let metadata = match root.symlink_metadata(CONFIG) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(empty(check)),
        Err(e) => return Err(e),
    };
    if !metadata.is_file() {
        return Err(invalid(
            "Hook configuration must be a regular single-link file",
        ));
    }
    let text = read_single_config(root, CONFIG, FILE_LIMIT)?
        .ok_or_else(|| invalid("Hook configuration is unavailable or linked"))?;
    project(&text, kind, check)
}
fn project(text: &str, kind: ProjectKind, check: bool) -> io::Result<Value> {
    let mut result = empty(check);
    // Deserialize only to a bounded YAML document; never resolve a file path or invoke a command from it.
    let doc = bounded_yaml(text);
    let doc = doc.as_ref().filter(|v| v.is_mapping());
    let mut scripts = json!({});
    let mut tab_list = vec![];
    let mut policy = None;
    if let Some(cfg) = doc {
        for key in ["setup", "archive"] {
            if let Some(s) = field(&cfg["scripts"][key]) {
                scripts[key] = s.into();
            }
        }
        tab_list = tabs(&cfg["defaultTabs"], kind);
        policy = cfg["setupAgentStartupPolicy"]
            .as_str()
            .filter(|p| matches!(*p, "start-immediately" | "wait-for-setup"));
    }
    let has_scripts = !scripts.as_object().unwrap().is_empty();
    let effective = has_scripts.then(|| json!({"scripts":scripts}));
    if check {
        result["hasHooks"] = true.into();
        if has_scripts || !tab_list.is_empty() || policy.is_some() {
            let mut hooks = json!({"scripts":scripts});
            if !tab_list.is_empty() {
                hooks["defaultTabs"] = tab_list.into();
            }
            if let Some(p) = policy {
                hooks["setupAgentStartupPolicy"] = p.into();
            }
            result["hooks"] = hooks;
        }
        result["mayNeedUpdate"] = (result["hooks"].is_null()
            && text.lines().any(|line| {
                let Some((key, tail)) = line.split_once(':') else {
                    return false;
                };
                key.starts_with(|c: char| c.is_ascii_alphabetic())
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                    && (tail.is_empty() || tail.starts_with(char::is_whitespace))
                    && !matches!(
                        key,
                        "scripts"
                            | "setupAgentStartupPolicy"
                            | "defaultTabs"
                            | "environmentRecipes"
                            | "issueCommand"
                            | "worktree"
                    )
            }))
        .into();
        return Ok(result);
    }
    result["hasHooksFile"] = true.into();
    result["source"] = CONFIG.into();
    result["hooks"] = effective.into();
    if let Some(s) = scripts["archive"].as_str() {
        result["archiveTrust"] = trust(s);
    }
    let setup = scripts["setup"].as_str();
    let mut parts = Vec::new();
    if let Some(s) = setup {
        parts.push(s.to_owned());
    }
    let mut has_tab = false;
    for (index, tab) in tab_list.iter().enumerate() {
        if let Some(cmd) = tab["command"].as_str() {
            let label = tab["title"]
                .as_str()
                .map(|s| format!(" {s}"))
                .unwrap_or_default();
            parts.push(format!("# defaultTabs[{}]{label}\n{cmd}", index + 1));
            has_tab = true;
        }
    }
    if !parts.is_empty() {
        let kind = match (setup, has_tab) {
            (Some(_), true) => "setup-and-default-tabs",
            (None, true) => "default-tabs",
            _ => "setup",
        };
        let content = parts.join("\n\n");
        if content.len() > FILE_LIMIT {
            return Err(invalid("Combined hook configuration exceeds 256 KiB"));
        }
        result["setupConfig"] = json!({"source":"yaml","kind":kind,"command":content});
        result["setupTrust"] = trust(&content);
    }
    Ok(result)
}
impl Store {
    pub fn checkout_hook_inspection(&self, path: &Path, check: bool) -> io::Result<Value> {
        let project = self.get(path)?;
        at(&checkout_root(&project.path)?, project.kind, check)
    }
}
