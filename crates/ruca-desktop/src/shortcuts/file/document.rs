//! Version 1 of keybindings.json. A common section is overlaid by the current
//! platform. Keep the original object so editing one binding preserves the rest.
use super::super::{
    Bound, Chord, Chords, Command, Key, bindings, defaults, fixed, held, later, name, unbound,
};
use super::chord::{bindings_for, format_binding};
use serde::{Deserialize, Deserializer, de};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fmt, sync::LazyLock};

pub(super) const PLATFORM: &str = if cfg!(target_os = "macos") {
    "darwin"
} else if cfg!(windows) {
    "win32"
} else {
    "linux"
};

const RESERVED: [&str; 5] = [
    "version",
    "$schema",
    "migrations",
    "platforms",
    "keybindings",
];

type Object = Map<String, Value>;

// serde_json::Value alone silently keeps the last duplicate. Reject a
// duplicate in a binding section before it can hide a previous override.
struct Unique(Object);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> de::Visitor<'de> for Fields {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut input: A) -> Result<Unique, A::Error> {
                let mut object = Object::new();
                while let Some(field) = input.next_key::<String>()? {
                    if object.contains_key(&field) {
                        return Err(de::Error::custom(format!("Duplicate field {field:?}")));
                    }
                    let value = match field.as_str() {
                        "keybindings" | "platforms" | "darwin" | "linux" | "win32" => {
                            Value::Object(input.next_value::<Unique>()?.0)
                        }
                        _ => input.next_value()?,
                    };
                    object.insert(field, value);
                }
                Ok(Unique(object))
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

fn commands() -> impl Iterator<Item = Command> {
    defaults()
        .into_iter()
        .map(|(command, ..)| command)
        .chain(unbound())
}

fn action(id: &str) -> Option<Command> {
    static COMMANDS: LazyLock<BTreeMap<String, Command>> = LazyLock::new(|| {
        let mut all = BTreeMap::new();
        for command in commands() {
            all.insert(name(command), command);
            all.entry(command.action().to_owned()).or_insert(command);
        }
        all
    });
    COMMANDS.get(id).copied()
}

fn values(chords: &[Chord]) -> Result<Value, String> {
    Ok(Value::Array(
        chords
            .iter()
            .map(|chord| format_binding(chord).map(Value::String))
            .collect::<Result<_, _>>()?,
    ))
}

fn parse_section(
    section: &Object,
    root: bool,
    warnings: &mut Vec<String>,
) -> Result<Chords, String> {
    let mut overrides = Chords::new();
    for (id, value) in section {
        if root && RESERVED.contains(&id.as_str()) {
            continue;
        }
        let Some(command) = action(id) else {
            if warnings.len() < 12 {
                warnings.push(format!("Unknown shortcut {id:?}. It is ignored."));
            }
            continue;
        };
        let chords = match bindings_for(command, value) {
            Ok(chords) => chords,
            Err(e) if later(command) => {
                warnings.push(format!("{id} — {e} It is ignored."));
                continue;
            }
            Err(e) => return Err(format!("{id} — {e}")),
        };
        let mut insert = |cmd, chords| {
            if overrides.insert(name(cmd), Bound::Many(chords)).is_some() {
                return Err(format!("{id} is assigned twice in this section."));
            }
            Ok(())
        };
        // A single upstream action controls the whole 1–9 range. The legacy
        // per-index names remain readable for unusual existing profiles.
        if id == command.action()
            && matches!(command, Command::SelectTab(_) | Command::SelectWorkspace(_))
        {
            if chords
                .iter()
                .any(|chord| !matches!(chord.key.as_bytes(), [b'1'..=b'9']))
            {
                return Err(format!("{id} requires a digit from 1 to 9."));
            }
            let mut chords = chords;
            let mut modifiers = std::collections::BTreeSet::new();
            chords.retain(|chord| modifiers.insert(held(chord.keys().unwrap().0)));
            for index in 1..=9 {
                let cmd = if matches!(command, Command::SelectTab(_)) {
                    Command::SelectTab(index)
                } else {
                    Command::SelectWorkspace(index)
                };
                insert(
                    cmd,
                    chords
                        .iter()
                        .cloned()
                        .map(|mut chord| {
                            chord.key = index.to_string();
                            chord
                        })
                        .collect(),
                )?;
            }
        } else {
            insert(command, chords)?;
        }
    }
    Ok(overrides)
}

/// Takes from the commands that came later the keys another one has. The file with both was
/// valid when nothing knew their names, as one with Orca's keys, and all of it must stay so.
fn give_way(chords: &mut Chords, warnings: &mut Vec<String>) -> Result<(), String> {
    let (late, mut kept): (Vec<_>, Vec<_>) =
        bindings(chords).into_iter().partition(|(c, ..)| later(*c));
    for (command, modifiers, key) in late {
        let same = |m, k| k == key && held(m) == held(modifiers);
        let other = kept
            .iter()
            .find(|(c, m, k)| *c != command && same(*m, *k))
            .map(|(other, ..)| other.action());
        let (Some(other), Some(Bound::Many(keys))) = (other, chords.get_mut(&name(command))) else {
            kept.push((command, modifiers, key));
            continue;
        };
        keys.retain(|chord| !chord.keys().is_some_and(|(m, k)| same(m, k)));
        let chord = format_binding(&Chord::of_binding(modifiers, key))?;
        warnings.push(format!(
            "{chord} is assigned to {other}, so {} does not get it. Choose other keys.",
            command.action()
        ));
    }
    Ok(())
}

fn validate(chords: &Chords) -> Result<(), String> {
    let mut seen = BTreeMap::<([bool; 4], Option<Key>), Command>::new();
    for (command, modifier, key) in bindings(chords) {
        if let Some(other) = seen.insert((held(modifier), key), command)
            && command != other
        {
            let chord = format_binding(&Chord::of_binding(modifier, key))?;
            return Err(format!(
                "{chord} is assigned to both {} and {}. Remove or disable one binding.",
                other.action(),
                command.action()
            ));
        }
    }
    Ok(())
}

pub(super) struct Document {
    root: Object,
    pub(super) chords: Chords,
    pub(super) warnings: Vec<String>,
}

impl Default for Document {
    fn default() -> Self {
        let mut root = Object::new();
        root.insert("keybindings".into(), json!({}));
        root.insert(
            "platforms".into(),
            json!({"darwin":{},"linux":{},"win32":{}}),
        );
        Self {
            root,
            chords: Chords::new(),
            warnings: Vec::new(),
        }
    }
}

impl Document {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, String> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let Unique(root) = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        if root.get("version").is_some_and(|v| v != 1) {
            return Err("Unsupported keybindings version. Expected version 1.".into());
        }
        let mut warnings = vec![];
        let common = root.get("keybindings").and_then(Value::as_object);
        let mut chords = parse_section(common.unwrap_or(&root), common.is_none(), &mut warnings)
            .map_err(|e| format!("keybindings — {e}"))?;
        if let Some(platforms) = root.get("platforms").and_then(Value::as_object) {
            for (key, section) in platforms {
                if key == PLATFORM {
                    let overrides = parse_section(
                        section.as_object().expect("validated section"),
                        false,
                        &mut warnings,
                    )
                    .map_err(|e| format!("platforms.{key} — {e}"))?;
                    chords.extend(overrides);
                } else if !matches!(key.as_str(), "darwin" | "linux" | "win32")
                    && warnings.len() < 12
                {
                    warnings.push(format!("Unknown platform {key:?}. It is ignored."));
                }
            }
        }
        give_way(&mut chords, &mut warnings)?;
        validate(&chords)?;
        for (command, modifiers, key, title) in fixed::overlaps(&chords) {
            let chord = format_binding(&Chord::of_binding(modifiers, Some(key)))?;
            warnings.push(format!(
                "{chord} is assigned to {}, but Ruca also uses it for {title:?}. Choose other keys.",
                command.action()
            ));
        }
        Ok(Self {
            root,
            chords,
            warnings,
        })
    }

    fn platform(root: &mut Object) -> &mut Object {
        root.insert("version".into(), 1.into());
        let platforms = root
            .entry("platforms")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("validated platforms");
        platforms
            .entry(PLATFORM)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("validated platform")
    }

    pub(super) fn inherited(&self, command: Command) -> bool {
        let common = self
            .root
            .get("keybindings")
            .and_then(Value::as_object)
            .unwrap_or(&self.root);
        common.contains_key(command.action()) || common.contains_key(&name(command))
    }

    pub(super) fn platform_entry(&self, command: Command) -> bool {
        self.root
            .get("platforms")
            .and_then(|v| v[PLATFORM].as_object())
            .is_some_and(|section| {
                section.contains_key(command.action()) || section.contains_key(&name(command))
            })
    }

    pub(super) fn has_overrides(&self) -> bool {
        self.root
            .get("platforms")
            .and_then(|v| v[PLATFORM].as_object())
            .is_some_and(|section| section.keys().any(|id| action(id).is_some()))
    }

    /// Only write overrides in the active platform. A reset reveals any
    /// shared binding for that command. Unknown commands stay in the file.
    pub(super) fn edited(
        &self,
        change: Option<(Command, Option<&[Chord]>)>,
    ) -> Result<Vec<u8>, String> {
        let mut root = self.root.clone();
        let platform = Self::platform(&mut root);
        match change {
            Some((command, keys)) => {
                platform.remove(&name(command));
                if let Some(keys) = keys {
                    platform.insert(command.action().into(), values(keys)?);
                } else {
                    platform.remove(command.action());
                }
            }
            None => platform.retain(|id, _| action(id).is_none()),
        }
        Self::encode(&root)
    }

    pub(super) fn initial(legacy: &Chords) -> Result<Vec<u8>, String> {
        let mut root = Self::default().root;
        let platform = Self::platform(&mut root);
        for (id, bound) in legacy {
            let key = match action(id) {
                Some(Command::SelectTab(_) | Command::SelectWorkspace(_)) | None => id.as_str(),
                Some(command) => command.action(),
            };
            if platform
                .insert(key.into(), values(bound.chords())?)
                .is_some()
            {
                return Err(format!("Multiple legacy entries for {key}."));
            }
        }
        Self::encode(&root)
    }

    fn encode(root: &Object) -> Result<Vec<u8>, String> {
        let mut bytes = serde_json::to_vec_pretty(root).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}
