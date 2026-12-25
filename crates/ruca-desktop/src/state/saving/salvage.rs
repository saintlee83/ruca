//! Reads a `desktop.json` in which another version of Ruca, or a person, left a value that this
//! one cannot read. That value alone falls back to its default.
use super::Saved;
use serde_json::{Map, Value};

pub(super) fn read(bytes: &[u8]) -> Option<Saved> {
    let raw = serde_json::from_slice::<Value>(bytes).ok()?;
    let read = |value| serde_json::from_value::<Saved>(value).ok();
    read(readable(raw, &|value| read(value).is_some()).filter(Value::is_object)?)
}

/// `raw` without the values that cannot be read.
fn readable(raw: Value, reads: &dyn Fn(Value) -> bool) -> Option<Value> {
    if reads(raw.clone()) {
        return Some(raw);
    }
    let kept = match raw {
        Value::Object(map) => {
            let field = |(key, value): (String, Value)| {
                let alone = |value| reads(Map::from_iter([(key.clone(), value)]).into());
                let value = readable(value, &alone)?;
                Some((key, value))
            };
            Value::Object(map.into_iter().filter_map(field).collect())
        }
        Value::Array(list) => {
            let item = |value| readable(value, &|value| reads(vec![value].into()));
            Value::Array(list.into_iter().filter_map(item).collect())
        }
        _ => return None,
    };
    reads(kept.clone()).then_some(kept)
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn a_value_this_version_cannot_read_costs_no_other_setting() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let text = serde_json::json!({
            "sidebar_hidden": true,
            "zoom": "large",
            "settings": {
                "terminal_font_size": 18,
                "autosave": "sometimes",
                "sidebar_tint": [1, 2],
                "keep_awake": "on",
            },
            "workspaces": {"/w": {
                "tabs": ["Chat", {"LaterTab": {"id": 1}}, {"File": "notes"}],
                "front": 0,
                "asleep": "deeply",
            }},
        })
        .to_string();
        fs::write(dir.join(FILE), &text)?;
        let (mut saved, locked, mut writes) = WindowWrites::load(dir);
        assert!(!locked && saved.sidebar_hidden);
        assert_eq!(saved.zoom, None);
        assert_eq!(saved.settings.terminal_font_size, 18.);
        assert_eq!(saved.settings.keep_awake, "on");
        assert!(!saved.settings.autosave);
        let tabs = &saved.workspaces["/w"].tabs;
        let later = SavedTab::Unknown(serde_json::json!({"LaterTab": {"id": 1}}));
        assert!(*tabs == [SavedTab::Chat, later, SavedTab::File("notes".into())]);
        // Reading alone changes nothing. The first save keeps a copy of the whole file, once.
        assert_eq!(fs::read_to_string(dir.join(FILE))?, text);
        for size in [15., 16.] {
            saved.settings.terminal_font_size = size;
            writes.store(dir, &saved)?;
        }
        let mut copies = vec![];
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.to_string_lossy().contains("desktop.unreadable-") {
                copies.push(fs::read_to_string(path)?);
            }
        }
        assert_eq!(copies, [text]);
        assert!(Saved::load(dir) == (saved, false));
        // What is no JSON object at all still waits for the user's choice.
        for broken in ["{", "[1]", "7"] {
            fs::write(dir.join(FILE), broken)?;
            assert!(Saved::load(dir).1, "{broken}");
        }
        Ok(())
    }
}
