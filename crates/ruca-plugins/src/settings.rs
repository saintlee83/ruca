use super::invalid;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, io};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SettingKind {
    String,
    Boolean,
    Integer,
    Number,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Declaration {
    pub key: String,
    title: String,
    #[serde(rename = "type")]
    kind: SettingKind,
    #[serde(default, deserialize_with = "present_default")]
    default: Option<Value>,
    #[serde(rename = "enum")]
    choices: Option<Vec<Value>>,
    enum_labels: Option<Vec<String>>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    max_length: Option<usize>,
    // Display hints: one of the wrong type is ignored, so an installed manifest keeps loading.
    #[serde(default)]
    description: Value,
    #[serde(default)]
    placeholder: Value,
    #[serde(default)]
    multiline: Value,
    /// Anything but false hides the value from every reader except the plugin.
    #[serde(default)]
    secret: Value,
}

/// A declared setting as its owner edits it. Its text is the plugin's own, as written.
pub struct Setting {
    pub key: String,
    pub title: String,
    pub description: String,
    pub placeholder: String,
    pub kind: SettingKind,
    /// The allowed values with their labels, when only some are.
    pub choices: Vec<(Value, String)>,
    pub max_length: Option<usize>,
    pub multiline: bool,
    pub secret: bool,
    pub default: Option<Value>,
    /// What the plugin reads; never given for a secret, or when `invalid`.
    pub value: Option<Value>,
    /// Whether the owner or the plugin saved a value other than the default.
    pub changed: bool,
    /// Whether the saved value no longer fits the declaration, as after an update.
    pub invalid: bool,
}

fn present_default<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

impl Declaration {
    /// Why `value` cannot be this setting's, in Orca's words, leaving its choices aside.
    fn issue(&self, value: &Value) -> Option<String> {
        let number = value.as_f64();
        let (fits, wanted) = match self.kind {
            SettingKind::String => (value.is_string(), "a string"),
            SettingKind::Boolean => (value.is_boolean(), "a boolean"),
            SettingKind::Number => (number.is_some(), "a number"),
            SettingKind::Integer => (number.is_some_and(|n| n.fract() == 0.0), "an integer"),
        };
        if !fits {
            return Some(format!("must be {wanted}"));
        }
        if let Some(min) = self.minimum.filter(|min| number.is_some_and(|n| n < *min)) {
            return Some(format!("must be at least {min}"));
        }
        if let Some(max) = self.maximum.filter(|max| number.is_some_and(|n| n > *max)) {
            return Some(format!("must be at most {max}"));
        }
        let longest = self.max_length.unwrap_or(10_000);
        value
            .as_str()
            .is_some_and(|v| v.encode_utf16().count() > longest)
            .then(|| format!("must be at most {longest} characters"))
    }

    fn accepts(&self, value: &Value) -> bool {
        self.issue(value).is_none()
    }

    /// The reason never quotes the value, which can be a secret.
    pub fn validate(&self, value: &Value) -> io::Result<()> {
        let issue = self.issue(value).or_else(|| {
            let choices = self.choices.as_ref()?;
            (!choices.iter().any(|c| same(c, value)))
                .then(|| "must be one of its choices".to_owned())
        });
        match issue {
            None => Ok(()),
            Some(issue) => {
                // The command line prints this as it is.
                let title = self.title.replace(char::is_control, " ");
                Err(invalid(&format!("{title} {issue}.")))
            }
        }
    }

    fn secret(&self) -> bool {
        !matches!(self.secret, Value::Null | Value::Bool(false))
    }

    fn shown(self, saved: Option<Value>) -> Setting {
        let secret = self.secret();
        let invalid = saved.as_ref().is_some_and(|v| self.validate(v).is_err());
        let changed = saved
            .as_ref()
            .is_some_and(|v| self.default.as_ref().is_none_or(|d| !same(d, v)));
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let choices = match (self.choices, self.kind) {
            (Some(choices), _) => {
                let labels = self.enum_labels.unwrap_or_else(|| {
                    let label = |c: &Value| c.as_str().map_or_else(|| c.to_string(), str::to_owned);
                    choices.iter().map(label).collect()
                });
                choices.into_iter().zip(labels).collect()
            }
            // A switch would have to show which way a secret is set.
            (None, SettingKind::Boolean) if secret => {
                vec![(true.into(), "On".into()), (false.into(), "Off".into())]
            }
            _ => vec![],
        };
        Setting {
            description: text(&self.description),
            placeholder: text(&self.placeholder),
            multiline: self.multiline == true,
            value: saved
                .or_else(|| self.default.clone())
                .filter(|_| !secret && !invalid),
            default: self.default.filter(|_| !secret),
            key: self.key,
            title: self.title,
            kind: self.kind,
            max_length: self.max_length,
            choices,
            secret,
            changed,
            invalid,
        }
    }
}

/// Equal as the plugin compares them: 1 and 1.0 are one number.
fn same(a: &Value, b: &Value) -> bool {
    a == b || a.is_number() && a.as_f64() == b.as_f64()
}

pub(super) fn validate_declarations(declared: &[Declaration], permitted: bool) -> io::Result<()> {
    let mut keys = HashSet::new();
    if declared.len() > 64 {
        return Err(invalid("At most 64 worker settings may be declared"));
    }
    if !permitted && !declared.is_empty() {
        return Err(invalid("Declared settings require settings:own"));
    }
    for d in declared {
        if !d.key.starts_with(|c: char| c.is_ascii_alphabetic())
            || d.key.len() > 64
            || !d
                .key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !valid_key(&d.key)
            || !keys.insert(&d.key)
            || d.title.trim().is_empty()
            || d.title.encode_utf16().count() > 120
            || d.max_length.is_some_and(|n| !(1..=10_000).contains(&n))
            || d.choices.as_ref().is_some_and(|options| {
                options.is_empty()
                    || options.len() > 64
                    || options.iter().any(|v| {
                        !(v.is_string() || v.is_number())
                            || !d.accepts(v)
                            || v.as_str().is_some_and(|s| s.encode_utf16().count() > 256)
                    })
            })
            || d.enum_labels.as_ref().is_some_and(|v| {
                d.choices.as_ref().is_none_or(|c| c.len() != v.len())
                    || v.iter()
                        .any(|l| l.trim().is_empty() || l.encode_utf16().count() > 120)
            })
        {
            return Err(invalid("Invalid plugin setting declaration"));
        }
        if let Some(default) = &d.default {
            d.validate(default)?;
        }
    }
    Ok(())
}

pub(super) fn defaults(declared: &[Declaration]) -> Map<String, Value> {
    declared
        .iter()
        .filter_map(|d| Some((d.key.clone(), d.default.clone()?)))
        .collect()
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.encode_utf16().count() <= 256
        && !matches!(key, "__proto__" | "prototype" | "constructor")
}

pub(super) fn bounded_map(value: &Value) -> io::Result<String> {
    let entries = value
        .as_object()
        .ok_or_else(|| invalid("Malformed worker data"))?;
    if entries.len() > 1024
        || entries
            .iter()
            .any(|(k, v)| !valid_key(k) || v.to_string().len() > 256 * 1024)
    {
        return Err(invalid("Worker key or value exceeds its limits"));
    }
    let text = value.to_string();
    if text.len() > 5 * 1024 * 1024 {
        return Err(invalid("Worker data exceeds 5 MiB"));
    }
    Ok(text)
}

pub(super) fn read(db: &Connection, id: &str) -> io::Result<Map<String, Value>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT overrides FROM worker_settings WHERE worker_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(io::Error::other)?;
    Ok(serde_json::from_str(raw.as_deref().unwrap_or("{}"))?)
}

/// The declared settings with what `id` saved for each.
pub(super) fn shown(
    db: &Connection,
    id: &str,
    declared: Vec<Declaration>,
) -> io::Result<Vec<Setting>> {
    let mut saved = read(db, id)?;
    Ok(declared
        .into_iter()
        .map(|d| {
            let value = saved.remove(&d.key);
            d.shown(value)
        })
        .collect())
}

pub(super) fn save(db: &Connection, id: &str, overrides: &Value) -> io::Result<()> {
    let text = bounded_map(overrides)?;
    db.execute(
        "INSERT INTO worker_settings(worker_id,overrides) VALUES(?1,?2)
        ON CONFLICT(worker_id) DO UPDATE SET overrides=excluded.overrides",
        params![id, text],
    )
    .map_err(io::Error::other)?;
    Ok(())
}

pub(super) fn owner(
    db: &mut Connection,
    plugin: &str,
    key: Option<&str>,
    raw: Option<&str>,
    reset: bool,
) -> io::Result<Value> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    let declared = super::Manifest::parse(&super::saved_manifest(&tx, plugin)?)?
        .contributes
        .settings;
    let mut overrides = read(&tx, plugin)?;
    if let Some(key) = key {
        let setting = declared
            .iter()
            .find(|d| d.key == key)
            .ok_or_else(|| invalid("Undeclared setting"))?;
        if raw.is_some_and(|raw| raw.len() > 256 * 1024) {
            return Err(invalid("Setting value exceeds 256 KiB"));
        }
        if raw.is_some() || reset {
            let value: Value = serde_json::from_str(raw.unwrap_or("null"))?;
            if value.is_null() {
                overrides.remove(key);
            } else {
                setting.validate(&value)?;
                overrides.insert(key.to_owned(), value);
            }
            save(&tx, plugin, &json!(overrides))?;
        }
    }
    let mut visible = defaults(&declared);
    for d in declared {
        if d.secret() {
            visible.remove(&d.key);
        } else if let Some(v) = overrides.remove(&d.key) {
            visible.insert(d.key, v);
        }
    }
    tx.commit().map_err(io::Error::other)?;
    Ok(match key {
        Some(key) => visible.remove(key).unwrap_or(Value::Null),
        None => Value::Object(visible),
    })
}
