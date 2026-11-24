use super::{FILE, Node};
use serde::{
    Deserializer,
    de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor},
};
use std::fmt;

/// Keep strings and line boundaries intact while removing JSONC comments and trailing commas.
pub(super) fn jsonc(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut bytes = text.as_bytes().to_vec();
    let mut i = 0;
    let mut previous = None;
    let mut trailing = None;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                trailing = None;
                i += 1;
                loop {
                    match bytes.get(i)? {
                        b'\\' => i += 2,
                        b'"' => {
                            previous = Some(b'"');
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                let end = bytes[i..]
                    .iter()
                    .position(|&b| matches!(b, b'\n' | b'\r'))
                    .map(|n| i + n)
                    .unwrap_or(bytes.len());
                bytes[i..end].fill(b' ');
                i = end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = i + 2 + bytes[i + 2..].windows(2).position(|w| w == b"*/")? + 2;
                for byte in &mut bytes[i..end] {
                    if !matches!(*byte, b'\r' | b'\n') {
                        *byte = b' ';
                    }
                }
                i = end;
            }
            b if b.is_ascii_whitespace() => i += 1,
            b => {
                if matches!(b, b']' | b'}')
                    && let Some(comma) = trailing.take()
                {
                    bytes[comma] = b' ';
                }
                trailing =
                    if b == b',' && !matches!(previous, None | Some(b'[' | b'{' | b',' | b':')) {
                        Some(i)
                    } else {
                        None
                    };
                previous = Some(b);
                i += 1;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

// Aliases are resolved by the YAML parser. Count the expanded strings and nodes before allocating
// the resulting data, since the size of the input alone cannot bound a workflow with aliases.
struct Budget {
    bytes: usize,
    nodes: usize,
}
impl<'de> DeserializeSeed<'de> for &mut Budget {
    type Value = Node;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Node, D::Error> {
        self.nodes = self
            .nodes
            .checked_sub(1)
            .ok_or_else(|| D::Error::custom("too many workflow values"))?;
        d.deserialize_any(self)
    }
}
impl<'de> Visitor<'de> for &mut Budget {
    type Value = Node;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bounded workflow data")
    }
    fn visit_str<E: Error>(self, v: &str) -> Result<Node, E> {
        self.bytes = self
            .bytes
            .checked_sub(v.len())
            .ok_or_else(|| E::custom("expanded workflow exceeds byte limit"))?;
        Ok(Node::String(v.into()))
    }
    fn visit_unit<E: Error>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_bool<E: Error>(self, v: bool) -> Result<Node, E> {
        Ok(v.into())
    }
    fn visit_i64<E: Error>(self, v: i64) -> Result<Node, E> {
        Ok(v.into())
    }
    fn visit_u64<E: Error>(self, v: u64) -> Result<Node, E> {
        Ok(v.into())
    }
    fn visit_f64<E: Error>(self, v: f64) -> Result<Node, E> {
        Ok(v.into())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut rows: A) -> Result<Node, A::Error> {
        let mut list = Vec::new();
        while let Some(v) = rows.next_element_seed(&mut *self)? {
            list.push(v);
        }
        Ok(Node::Sequence(list))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Node, A::Error> {
        let mut map = serde_yaml_ng::Mapping::new();
        while let Some(key) = entries.next_key_seed(&mut *self)? {
            if !key.is_string() || map.contains_key(&key) {
                return Err(A::Error::custom("expected unique string keys"));
            }
            map.insert(key, entries.next_value_seed(&mut *self)?);
        }
        Ok(Node::Mapping(map))
    }
}
pub(crate) fn bounded_yaml(text: &str) -> Option<Node> {
    let mut docs = serde_yaml_ng::Deserializer::from_str(text);
    let mut data = Budget {
        bytes: 4 * FILE,
        nodes: 16_384,
    }
    .deserialize(docs.next()?)
    .ok()?;
    if docs.next().is_some() {
        return None;
    }
    data.apply_merge().ok()?;
    Some(data)
}
