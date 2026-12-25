//! Reads a `desktop.json` in which another version of Ruca, or a person, left a value that this
//! one cannot read. That value alone falls back to its default.
use super::Saved;
use serde_json::Value;

// shortcut: reads the file again for each value left out, find them in one pass if a file ever holds
// thousands.
pub(super) fn read(bytes: &[u8]) -> Option<Saved> {
    let raw = serde_json::from_slice::<Value>(bytes).ok();
    let mut raw = raw.filter(Value::is_object)?;
    loop {
        // Each value stands on a line of its own, so the line of an error names the value.
        let text = serde_json::to_string_pretty(&raw).ok()?;
        let error = match serde_json::from_str(&text) {
            Ok(saved) => return Some(saved),
            Err(error) => error,
        };
        // Valid JSON is only out of order for a list of a set length that has more.
        if !cut(&mut raw, error.line().checked_sub(1)?, error.is_syntax()) {
            return None;
        }
    }
}

/// How many lines `value` takes.
fn lines(value: &Value) -> usize {
    match value {
        Value::Object(map) if !map.is_empty() => 2 + map.values().map(lines).sum::<usize>(),
        Value::Array(list) if !list.is_empty() => 2 + list.iter().map(lines).sum::<usize>(),
        _ => 1,
    }
}

/// Takes the value on `line` out of `value`, or the whole list it stands in when that is too
/// `long`. False when it is `value` itself.
fn cut(value: &mut Value, line: usize, long: bool) -> bool {
    let mut next = 1;
    let mut within = |child: &Value| {
        let from = next;
        next += lines(child);
        (from..next).contains(&line).then(|| line - from)
    };
    match value {
        Value::Object(map) => {
            let mut fields = map.iter();
            let Some((key, line)) =
                fields.find_map(|(key, child)| Some((key.clone(), within(child)?)))
            else {
                return false;
            };
            if !map
                .get_mut(&key)
                .is_some_and(|child| cut(child, line, long))
            {
                map.remove(&key);
            }
        }
        Value::Array(list) => {
            let mut items = list.iter().enumerate();
            let Some((at, line)) = items.find_map(|(at, child)| Some((at, within(child)?))) else {
                return false;
            };
            if !cut(&mut list[at], line, long) {
                if long {
                    return false;
                }
                list.remove(at);
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::*;

    #[test]
    fn a_list_of_a_set_length_is_kept_whole_or_not_at_all() {
        for tint in ["[1, 2]", "[1, 2, 3, 4]", "[1, 2, 900]"] {
            let text = format!(r#"{{"settings": {{"sidebar_tint": {tint}, "zoom": 2}}}}"#);
            let settings = super::read(text.as_bytes()).unwrap().settings;
            let usual = crate::state::Settings::default().sidebar_tint;
            assert_eq!(settings.sidebar_tint, usual, "{tint}");
        }
    }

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
                "muted_workspaces": ["/a", 7, "/b"],
            },
            "review_notes": {"/w": [
                {"path": "a.rs", "line": 4, "text": "Rename this", "start_line": "two"},
                {"path": 7, "line": 4, "text": "Nowhere"},
            ]},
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
        assert_eq!(saved.settings.muted_workspaces, ["/a", "/b"]);
        // A note keeps its text without its first line, but is none without its path.
        let notes = &saved.review_notes["/w"];
        assert_eq!((notes.len(), &*notes[0].text), (1, "Rename this"));
        assert_eq!((notes[0].line, notes[0].start_line), (4, None));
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
