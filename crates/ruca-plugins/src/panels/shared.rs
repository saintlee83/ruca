//! Decode only the inert display tree returned by plugins.readPanelEntry.
//! Walk the borrowed JSON under explicit limits before allocating children.
//! In particular, do not clone or serialize an untrusted recursive value.
use super::{
    Block, Item, MAX_BYTES, MAX_LABEL, Panel, Tone, bounded, display, identifier, invalid,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io;

// The same limits as the local h() reader. Each ListItem counts as a node.
const MAX_NODES: usize = 128;
const MAX_DEPTH: usize = 8;
const MAX_TEXT: usize = 2048;

/// Check the exact installed key (`id` or `publisher.id`) and static panel ID
/// before sending anything to a paired runtime.
pub fn valid_request(plugin_key: &str, panel_id: &str) -> bool {
    if plugin_key.len() > 128 + 1 + 128 || !identifier(panel_id) {
        return false;
    }
    let manifest = match plugin_key.split_once('.') {
        Some((publisher, id)) => json!({"publisher":publisher,"id":id}),
        None => json!({"id":plugin_key}),
    };
    ruca_workspace::plugin::plugin_key(&manifest).is_ok_and(|key| key == plugin_key)
}

/// Decode a complete, successful RPC reply from the authenticated request.
/// The transport checks its request ID. The result identifies the panel but
/// does not repeat the plugin key, so callers must keep the original request
/// and drop the reply if the selected host or either identifier changes.
pub fn decode_shared(reply: &Value, plugin_key: &str, panel_id: &str) -> io::Result<Panel> {
    if !valid_request(plugin_key, panel_id) {
        return Err(invalid("Choose a valid plugin key and panel ID."));
    }
    decode(reply, panel_id).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "The host returned an invalid static panel.",
        )
    })
}

/// A missing nullable field is different from a null sent by the host.
/// Compare the complete set of keys, even on individual list items.
fn fields(value: &Value, keys: &[&str]) -> Option<()> {
    let object = value.as_object()?;
    (object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))).then_some(())
}

fn rpc_id(value: &Value) -> Option<()> {
    let id = value.as_str()?;
    (!id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b':')))
    .then_some(())
}

fn decode(reply: &Value, panel_id: &str) -> Option<Panel> {
    fields(reply, &["id", "ok", "_meta", "result"])?;
    if reply["ok"] != true {
        return None;
    }
    rpc_id(&reply["id"])?;
    fields(&reply["_meta"], &["runtimeId"])?;
    rpc_id(&reply["_meta"]["runtimeId"])?;
    let result = &reply["result"];
    fields(result, &["panelId", "title", "content"])?;
    if result["panelId"] != panel_id {
        return None;
    }
    let mut budget = Budget {
        nodes: MAX_NODES,
        bytes: MAX_BYTES,
    };
    bounded(Panel {
        panel_id: panel_id.to_owned(),
        title: budget.label(&result["title"])?,
        content: budget.block(&result["content"], 1)?,
    })
}

struct Budget {
    nodes: usize,
    bytes: usize,
}

impl Budget {
    fn take(&mut self, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.nodes = self.nodes.checked_sub(1)?;
        Some(())
    }

    fn text(&mut self, value: &Value, limit: usize) -> Option<String> {
        let text = value.as_str()?;
        self.bytes = self.bytes.checked_sub(text.len())?;
        display(text, limit).then(|| text.to_owned())
    }

    fn label(&mut self, value: &Value) -> Option<String> {
        self.text(value, MAX_LABEL)
    }

    fn optional(&mut self, value: &Value) -> Option<Option<String>> {
        if value.is_null() {
            Some(None)
        } else {
            Some(Some(self.label(value)?))
        }
    }

    fn block(&mut self, value: &Value, depth: usize) -> Option<Block> {
        self.take(depth)?;
        let kind = value["type"].as_str()?;
        Some(match kind {
            "Stack" | "Card" => {
                let stack = kind == "Stack";
                if stack {
                    fields(value, &["type", "children"])?;
                } else {
                    fields(value, &["type", "title", "description", "children"])?;
                }
                let children = value["children"].as_array()?;
                if children.len() > self.nodes || stack && children.is_empty() {
                    return None;
                }
                let children = children
                    .iter()
                    .map(|child| self.block(child, depth + 1))
                    .collect::<Option<Vec<_>>>()?;
                if stack {
                    Block::Stack { children }
                } else {
                    Block::Card {
                        title: self.label(&value["title"])?,
                        description: self.optional(&value["description"])?,
                        children,
                    }
                }
            }
            "Heading" => {
                fields(value, &["type", "text"])?;
                Block::Heading {
                    text: self.label(&value["text"])?,
                }
            }
            "Text" => {
                fields(value, &["type", "text"])?;
                Block::Text {
                    text: self.text(&value["text"], MAX_TEXT)?,
                }
            }
            "Badge" => {
                fields(value, &["type", "text", "tone"])?;
                let tone = &value["tone"];
                if tone.as_str()?.len() > MAX_LABEL {
                    return None;
                }
                Block::Badge {
                    text: self.label(&value["text"])?,
                    tone: Tone::deserialize(tone).ok()?,
                }
            }
            "Progress" => {
                fields(value, &["type", "label", "value"])?;
                let percent = value["value"].as_u64().filter(|n| *n <= 100)?;
                Block::Progress {
                    label: self.label(&value["label"])?,
                    value: percent as u8,
                }
            }
            "List" => {
                fields(value, &["type", "label", "items"])?;
                let rows = value["items"].as_array()?;
                if rows.is_empty() || rows.len() > self.nodes {
                    return None;
                }
                let mut items = Vec::with_capacity(rows.len());
                for row in rows {
                    self.take(depth + 1)?;
                    fields(row, &["title", "description"])?;
                    items.push(Item {
                        title: self.label(&row["title"])?,
                        description: self.optional(&row["description"])?,
                    });
                }
                Block::List {
                    label: self.optional(&value["label"])?,
                    items,
                }
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests;
