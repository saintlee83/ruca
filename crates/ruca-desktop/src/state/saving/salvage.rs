//! Reads a `desktop.json` in which another version of Ruca, or a person, left a value that this
//! one cannot read. That value alone falls back to its default.
use super::Saved;
use serde_json::{Error, Map, Value};

// shortcut: reads the file again for each value left out, find them in one pass if a file ever holds
// thousands.
pub(super) fn read(bytes: &[u8]) -> Option<Saved> {
    let raw = serde_json::from_slice::<Value>(bytes).ok();
    let mut raw = raw.filter(Value::is_object)?;
    loop {
        match parse(&raw) {
            Ok(saved) => return Some(saved),
            Err(error) => leave_out(&mut raw, &error)?,
        }
    }
}

/// Each value stands on a line of its own, so the line of an error names the value.
fn parse(raw: &Value) -> Result<Saved, Error> {
    serde_json::from_str(&serde_json::to_string_pretty(raw)?)
}

/// How many lines `value` takes.
fn lines(value: &Value) -> usize {
    match value {
        Value::Object(map) if !map.is_empty() => 2 + map.values().map(lines).sum::<usize>(),
        Value::Array(list) if !list.is_empty() => 2 + list.iter().map(lines).sum::<usize>(),
        _ => 1,
    }
}

/// The way to the innermost value that `line` is of, and the line it opens on.
fn on_line(value: &Value, line: usize) -> (Vec<String>, usize) {
    let children: Vec<(String, &Value)> = match value {
        Value::Object(map) => map
            .iter()
            .map(|(key, child)| (key.clone(), child))
            .collect(),
        Value::Array(list) => (0..).map(|at: usize| at.to_string()).zip(list).collect(),
        _ => vec![],
    };
    let mut opens = 2;
    for (name, child) in children {
        let next = opens + lines(child);
        if (opens..next).contains(&line) {
            let (mut way, at) = on_line(child, line + 1 - opens);
            way.insert(0, name);
            return (way, opens + at - 1);
        }
        opens = next;
    }
    (vec![], 1)
}

fn at<'a>(raw: &'a mut Value, way: &[String]) -> Option<&'a mut Value> {
    way.iter().try_fold(raw, |value, name| match value {
        Value::Object(map) => map.get_mut(name),
        Value::Array(list) => list.get_mut(name.parse::<usize>().ok()?),
        _ => None,
    })
}

/// Takes the value that `error` is about out of `raw`.
fn leave_out(raw: &mut Value, error: &Error) -> Option<()> {
    let (mut way, opens) = on_line(raw, error.line());
    // A list of a set length that has more is told at the first one too many.
    if error.to_string().starts_with("trailing characters") {
        way.pop();
    } else if let Value::Object(map) = at(raw, &way)?.clone() {
        // Of a flattened field it is told at the end of the object. Those that can be read alone
        // stay, which are none if the object lacks what it needs.
        let mut kept = Map::new();
        for (key, value) in &map {
            let alone = Value::from(Map::from_iter([(key.clone(), value.clone())]));
            let closes = opens + lines(&alone) - 1;
            *at(raw, &way)? = alone;
            if parse(raw).map_or_else(|error| error.line() > closes, |_| true) {
                kept.insert(key.clone(), value.clone());
            }
        }
        let some = !kept.is_empty() && kept.len() < map.len();
        *at(raw, &way)? = Value::from(if some { kept } else { map });
        if some {
            return Some(());
        }
    }
    let name = way.pop()?;
    match at(raw, &way)? {
        Value::Object(map) => _ = map.remove(&name)?,
        Value::Array(list) => _ = list.remove(name.parse::<usize>().ok()?),
        _ => return None,
    }
    Some(())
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
                "workspace_sort": 7,
                "skip_setup": ["/w"],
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
        // Told at the end of the settings, as the field is one of a flattened struct.
        assert!(saved.settings.view == Default::default());
        assert!(saved.settings.skip_setup.contains("/w"));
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
