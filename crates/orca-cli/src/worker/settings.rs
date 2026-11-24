use super::invalid;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, io};

#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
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
    kind: Kind,
    #[serde(default, deserialize_with = "present_default")]
    default: Option<Value>,
    #[serde(rename = "enum")]
    choices: Option<Vec<Value>>,
    enum_labels: Option<Vec<String>>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    max_length: Option<usize>,
}

fn present_default<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

impl Declaration {
    fn accepts(&self, value: &Value) -> bool {
        match self.kind {
            Kind::String => value
                .as_str()
                .is_some_and(|v| v.encode_utf16().count() <= self.max_length.unwrap_or(10_000)),
            Kind::Boolean => value.is_boolean(),
            Kind::Number | Kind::Integer => value.as_f64().is_some_and(|n| {
                (!matches!(self.kind, Kind::Integer) || n.fract() == 0.0)
                    && self.minimum.is_none_or(|min| n >= min)
                    && self.maximum.is_none_or(|max| n <= max)
            }),
        }
    }

    pub fn validate(&self, value: &Value) -> io::Result<()> {
        if self.accepts(value)
            && self.choices.as_ref().is_none_or(|choices| {
                choices
                    .iter()
                    .any(|c| c == value || c.is_number() && c.as_f64() == value.as_f64())
            })
        {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Invalid value for setting {}", self.key),
            ))
        }
    }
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
        if let Some(v) = overrides.remove(&d.key) {
            visible.insert(d.key, v);
        }
    }
    tx.commit().map_err(io::Error::other)?;
    Ok(match key {
        Some(key) => visible.remove(key).unwrap_or(Value::Null),
        None => Value::Object(visible),
    })
}
