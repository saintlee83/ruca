//! Static previews of Orca component panels. Local previews come from a
//! verified installation. Shared previews accept only the same display
//! data, with no source, HTML, paths, actions, settings or worker state.
mod literal;
mod shared;
pub use shared::{decode_shared, valid_request};
#[cfg(test)]
mod tests;

use super::{Manifest, invalid, package, paired};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, io};

const MAX_PANELS: usize = 64;
const MAX_BYTES: usize = 32 * 1024;
const MAX_LABEL: usize = 256;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    pub panel_id: String,
    pub title: String,
    pub content: Block,
}

#[derive(Serialize)]
#[serde(tag = "type")]
pub enum Block {
    Stack {
        children: Vec<Block>,
    },
    Card {
        title: String,
        description: Option<String>,
        children: Vec<Block>,
    },
    Text {
        text: String,
    },
    Heading {
        text: String,
    },
    Badge {
        text: String,
        tone: Tone,
    },
    List {
        label: Option<String>,
        items: Vec<Item>,
    },
    Progress {
        label: String,
        value: u8,
    },
}

#[derive(Serialize)]
pub struct Item {
    pub title: String,
    pub description: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Declaration {
    id: String,
    title: String,
    entry: String,
    ui: String,
    icon: Option<String>,
    when_hidden: Option<String>,
}

fn identifier(id: &str) -> bool {
    id.len() <= 64
        && !matches!(id, "prototype" | "constructor")
        && id.split('-').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn display(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text.len() <= limit
        && !text.contains(['<', '>', '\\', '`'])
        && !text.contains("://")
        && !text.split_whitespace().any(|word| {
            // Keep ordinary fractions and labels, but reject absolute paths even
            // inside punctuation or when a Windows path uses forward slashes.
            word.contains("../")
                || word
                    .split(['(', '[', '{', '"', '\'', '=', ':'])
                    .any(|part| part.starts_with(['/', '~']))
        })
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        && ruca_workspace::redact::shown(text) == text
}

fn preview(raw: &Value, main: &str, sources: &package::Sources) -> Option<Panel> {
    let entry: Declaration = serde_json::from_value(raw.clone()).ok()?;
    if entry.ui != "components"
        || !identifier(&entry.id)
        || !display(&entry.title, MAX_LABEL)
        || entry.icon.as_deref().is_some_and(|icon| !identifier(icon))
        || entry.when_hidden.as_deref().is_some_and(|v| v != "close")
        || !(entry.entry.ends_with(".js") || entry.entry.ends_with(".mjs"))
    {
        return None;
    }
    let module = package::entry(&entry.entry, sources).ok()?;
    if module == main {
        return None;
    }
    let source = sources.get(module)?;
    if source.len() > MAX_BYTES {
        return None;
    }
    let panel = Panel {
        panel_id: entry.id,
        title: entry.title,
        content: literal::parse(source)?,
    };
    bounded(panel)
}

/// The wire limit includes escaping, punctuation and component names.
fn bounded(panel: Panel) -> Option<Panel> {
    (serde_json::to_vec(&panel).ok()?.len() <= MAX_BYTES).then_some(panel)
}

fn declarations(m: &Manifest) -> &[Value] {
    m.contributes.panels.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn available(m: &Manifest, sources: &package::Sources) -> Vec<Panel> {
    let declarations = declarations(m);
    let Ok(main) = package::entry(&m.main, sources) else {
        return vec![];
    };
    if declarations.len() > MAX_PANELS {
        return vec![];
    }
    let mut seen = HashSet::new();
    let mut duplicates = HashSet::new();
    for id in declarations.iter().filter_map(|d| d["id"].as_str()) {
        if !seen.insert(id) {
            duplicates.insert(id);
        }
    }
    declarations
        .iter()
        .filter(|d| d["id"].as_str().is_some_and(|id| !duplicates.contains(id)))
        .filter_map(|d| preview(d, main, sources))
        .collect()
}

pub(super) fn read(m: &Manifest, sources: &package::Sources, panel_id: &str) -> io::Result<Panel> {
    let unsupported = || {
        invalid(
            "Choose one installed static h() panel. HTML, actions and dynamic content cannot be previewed.",
        )
    };
    let entries = declarations(m);
    if !identifier(panel_id) || entries.len() > MAX_PANELS {
        return Err(unsupported());
    }
    let mut matches = entries.iter().filter(|d| d["id"] == panel_id);
    let raw = matches.next().ok_or_else(unsupported)?;
    if matches.next().is_some() {
        return Err(unsupported());
    }
    let main = package::entry(&m.main, sources)?;
    preview(raw, main, sources).ok_or_else(unsupported)
}

pub(super) fn owner(db: &Connection, plugin: &str, selected: Option<&str>) -> io::Result<Value> {
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    let (manifest, fingerprint, sources) = paired::package_info(&tx, plugin)?;
    if let Some(id) = selected {
        return Ok(json!(read(&manifest, &sources, id)?));
    }
    let entries = available(&manifest, &sources);
    let unsupported = declarations(&manifest).len() - entries.len();
    let panels = entries
        .into_iter()
        .map(|p| json!({"panelId":p.panel_id,"title":p.title}))
        .collect::<Vec<_>>();
    Ok(
        json!({"pluginKey":plugin,"approvalFingerprint":fingerprint,"panels":panels,"unsupported":unsupported}),
    )
}
