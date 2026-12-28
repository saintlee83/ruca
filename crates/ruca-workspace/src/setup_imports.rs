//! Read setup suggestions from fixed repository paths. Candidates are data for owner review.
mod ci;
mod formats;
pub(crate) use formats::bounded_yaml;
pub use formats::jsonc;
#[cfg(test)]
mod tests;
mod tools;

use crate::{
    ProjectKind, Store,
    index::local_files::{Protected, checked_parent},
    manifest_tools,
};
use cap_fs_ext::DirExt;
use cap_std::fs::Dir;
use serde_json::{Value, json};
use serde_yaml_ng::Value as Node;
use std::{io, path::Path};

const FILE: usize = 256 * 1024;
const FIELD: usize = 64 * 1024;
const PARTS: usize = 256;
const SKIPPED: usize = 128;

pub(crate) struct Source {
    root: Dir,
    protected: Protected,
}
impl Source {
    pub(crate) fn open(store: &Store, root: Dir, root_path: &Path) -> io::Result<Self> {
        // Looking up an unrelated WSL UNC root for identity could start a stopped distribution.
        let protected = Protected::load_matching(&root, store, |path| {
            #[cfg(windows)]
            if let Some(other) = crate::wsl_unc_distro(path) {
                return crate::wsl_unc_distro(root_path)
                    .is_some_and(|own| own.eq_ignore_ascii_case(other));
            }
            let _ = (path, root_path);
            true
        })?;
        Ok(Self { root, protected })
    }

    pub(crate) fn text(&self, path: &str) -> Option<String> {
        let parts: Vec<_> = path.split('/').collect();
        let parent =
            checked_parent(self.root.try_clone().ok()?, &parts, &self.protected).ok()??;
        crate::repo_hooks::read_config(&parent, parts.last()?, FILE, true).ok()?
    }
    fn json(&self, path: &str, comments: bool) -> Option<Node> {
        let text = self.text(path)?;
        let data = if comments {
            formats::jsonc(&text)?
        } else {
            text
        };
        let value: Node = serde_json::from_str(&data).ok()?;
        value.is_mapping().then_some(value)
    }
    fn toml(&self, path: &str) -> Option<Node> {
        let text = self.text(path)?;
        let value: Node = toml_edit::de::from_str(&text).ok()?;
        value.is_mapping().then_some(value)
    }
}

pub(crate) fn checkout_root(path: &Path) -> io::Result<Dir> {
    let volume = path
        .ancestors()
        .last()
        .ok_or_else(|| crate::invalid("Missing repository root"))?;
    let mut root = Dir::open_ambient_dir(volume, cap_std::ambient_authority())?;
    for part in path.strip_prefix(volume).map_err(io::Error::other)?.iter() {
        root = root.open_dir_nofollow(part)?;
        #[cfg(windows)]
        if cap_std::fs::MetadataExt::file_attributes(&root.dir_metadata()?) & 0x400 != 0 {
            return Err(crate::invalid("Repository root contains a reparse point"));
        }
    }
    Ok(root)
}

impl Store {
    /// Inspect the primary registered Git checkout without changing a hook or starting a process.
    pub fn setup_imports(&self, path: &Path) -> io::Result<Vec<Value>> {
        let project = self.get(path)?;
        if project.kind != ProjectKind::Git {
            return Ok(Vec::new());
        }
        let root = checkout_root(&project.path)?;
        self.setup_imports_at(root, &project.path)
    }

    /// Inspect using the directory handle already pinned and authorized by the paired host.
    pub fn setup_imports_at(&self, root: Dir, root_path: &Path) -> io::Result<Vec<Value>> {
        let source = Source::open(self, root, root_path)?;
        // A malformed package.json is one unavailable suggestion; independent tools still apply.
        let manager = manifest_tools::package_manager(&source.root)
            .ok()
            .flatten()
            .map(|tool| tool.setup_candidate());
        Ok([
            tools::superset(&source),
            tools::conductor(&source),
            tools::codex(&source),
            tools::cmux(&source),
            tools::cursor(&source),
            tools::capy(&source),
            manager,
            ci::copilot(&source),
            ci::container(&source),
        ]
        .into_iter()
        .flatten()
        .collect())
    }
}

fn field(raw: &str) -> Option<String> {
    let text = raw.trim();
    (!text.is_empty() && raw.len() <= FIELD && !text.contains('\0')).then(|| text.to_owned())
}
fn join(parts: impl IntoIterator<Item = String>) -> Option<String> {
    let mut result = String::new();
    for part in parts {
        if result.len() + usize::from(!result.is_empty()) + part.len() > FIELD {
            return None;
        }
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(&part);
    }
    (!result.is_empty()).then_some(result)
}
fn command(value: &Node) -> Option<String> {
    match value {
        Node::String(s) => field(s),
        Node::Sequence(rows) if rows.len() <= PARTS => {
            join(rows.iter().filter_map(|v| v.as_str().and_then(field)))
        }
        _ => None,
    }
}
fn present(node: &Node) -> bool {
    match node {
        Node::Null => false,
        Node::String(s) => !s.is_empty(),
        Node::Sequence(a) => !a.is_empty(),
        Node::Mapping(m) => !m.is_empty(),
        _ => true,
    }
}
fn skipped(node: &Node, keys: &[&str], prefix: &str) -> Vec<String> {
    keys.iter()
        .filter(|&&key| present(&node[key]))
        .map(|key| format!("{prefix}{key}"))
        .collect()
}
fn mark(fields: &mut Vec<String>, value: String) {
    if fields.len() < SKIPPED && value.len() <= FIELD && !fields.contains(&value) {
        fields.push(value);
    }
}
fn candidate(
    provider: &str,
    label: &str,
    files: &[&str],
    setup: String,
    archive: Option<String>,
    skipped: Vec<String>,
) -> Value {
    let mut value = json!({"provider":provider,"label":label,"files":files,"setup":setup,"unsupportedFields":skipped});
    if let Some(script) = archive {
        value["archive"] = script.into();
    }
    value
}
