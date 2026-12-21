//! A bounded JSON reader. In particular, never let duplicate fields silently
//! select a different URL, command, server name or option.
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;

pub(super) struct Document {
    pub value: Value,
    pub names: Vec<String>,
}

struct Read<'a> {
    depth: u8,
    names: Option<&'a mut Vec<String>>,
}
impl<'de> DeserializeSeed<'de> for Read<'_> {
    type Value = Value;
    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        if self.depth > 7 {
            return Err(de::Error::custom("nested value"));
        }
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for Read<'_> {
    type Value = Value;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bounded MCP JSON")
    }
    fn visit_bool<E: de::Error>(self, b: bool) -> Result<Value, E> {
        Ok(b.into())
    }
    fn visit_u64<E: de::Error>(self, n: u64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_i64<E: de::Error>(self, n: i64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_str<E: de::Error>(self, s: &str) -> Result<Value, E> {
        if s.len() > 8192 || s.contains('\0') {
            return Err(de::Error::custom("invalid string"));
        }
        Ok(s.into())
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Value, S::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element_seed(Read {
            depth: self.depth + 1,
            names: None,
        })? {
            if out.len() >= 1000 {
                return Err(de::Error::custom("too many values"));
            }
            out.push(v);
        }
        Ok(out.into())
    }
    fn visit_map<M: MapAccess<'de>>(mut self, mut map: M) -> Result<Value, M::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.len() >= 256
                || key.is_empty()
                || key.len() > 256
                || key.chars().any(char::is_control)
                || out.contains_key(&key)
            {
                return Err(de::Error::custom("invalid key"));
            }
            let names = if self.depth == 0 && matches!(key.as_str(), "mcpServers" | "servers") {
                self.names.as_deref_mut()
            } else {
                if self.depth == 1
                    && let Some(names) = self.names.as_mut()
                {
                    names.push(key.clone())
                }
                None
            };
            let item = map.next_value_seed(Read {
                depth: self.depth + 1,
                names,
            })?;
            out.insert(key, item);
        }
        Ok(Value::Object(out))
    }
}

pub(super) fn parse(input: &[u8]) -> Result<Document, &'static str> {
    let mut de = serde_json::Deserializer::from_slice(input);
    let mut names = Vec::new();
    let value = Read {
        depth: 0,
        names: Some(&mut names),
    }
    .deserialize(&mut de)
    .map_err(|_| "invalid-document")?;
    de.end().map_err(|_| "invalid-document")?;
    Ok(Document { value, names })
}
