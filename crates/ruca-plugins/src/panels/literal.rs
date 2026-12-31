//! A closed grammar for a static default component written with Orca's h().
//! Parse to display values directly. Never invoke a JS engine or import a module.
use super::{Block, Item, MAX_LABEL, Tone, display};
use std::collections::{BTreeMap, BTreeSet};

const MAX_NODES: usize = 128;
const MAX_DEPTH: usize = 8;

struct Reader<'a> {
    rest: &'a str,
    tags: BTreeSet<&'a str>,
    left: usize,
}

pub(super) fn parse(source: &str) -> Option<Block> {
    let mut r = Reader {
        rest: source,
        tags: BTreeSet::new(),
        left: MAX_NODES,
    };
    r.word("import")?;
    r.expect("{")?;
    loop {
        let name = r.name()?;
        if !matches!(
            name,
            "h" | "Stack"
                | "Card"
                | "Heading"
                | "Text"
                | "Badge"
                | "List"
                | "ListItem"
                | "Progress"
        ) || !r.tags.insert(name)
        {
            return None;
        }
        if !r.eat(",") {
            break;
        }
    }
    r.expect("}")?;
    r.word("from")?;
    if !r.tags.contains("h") || r.string()? != "orca" {
        return None;
    }
    r.eat(";");
    r.word("export")?;
    r.word("default")?;
    let function = r.peek().starts_with("function");
    if function {
        r.word("function")?;
        if !r.peek().starts_with('(') {
            r.word("Panel")?;
        }
    }
    r.expect("(")?;
    r.expect(")")?;
    if function {
        r.expect("{")?;
        r.word("return")?;
        // A newline here ends the return statement in JavaScript.
        if r.rest
            .trim_start_matches([' ', '\t'])
            .starts_with(['\r', '\n'])
        {
            return None;
        }
    } else {
        r.expect("=>")?;
    }
    let content = r.block(1)?;
    r.eat(";");
    if function {
        r.expect("}")?;
        r.eat(";");
    }
    r.peek().is_empty().then_some(content)
}

impl<'a> Reader<'a> {
    fn peek(&mut self) -> &'a str {
        self.rest = self.rest.trim_start_matches([' ', '\n', '\r', '\t']);
        self.rest
    }

    fn eat(&mut self, token: &str) -> bool {
        if let Some(rest) = self.peek().strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, token: &str) -> Option<()> {
        self.eat(token).then_some(())
    }

    fn name(&mut self) -> Option<&'a str> {
        let text = self.peek();
        let n = text.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if n == 0 || n > 32 {
            return None;
        }
        self.rest = &text[n..];
        Some(&text[..n])
    }

    fn word(&mut self, word: &str) -> Option<()> {
        (self.name()? == word).then_some(())
    }

    fn string(&mut self) -> Option<String> {
        if self.eat("'") {
            let (literal, rest) = self.rest.split_once('\'')?;
            if literal.contains(['\\', '\n', '\r']) {
                return None;
            }
            self.rest = rest;
            return Some(literal.to_owned());
        }
        let mut values = serde_json::Deserializer::from_str(self.peek()).into_iter::<String>();
        let text = values.next()?.ok()?;
        self.rest = &self.rest[values.byte_offset()..];
        Some(text)
    }

    fn text(&mut self, limit: usize) -> Option<String> {
        let value = self.string()?;
        display(&value, limit).then_some(value)
    }

    fn tag(&mut self, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.left = self.left.checked_sub(1)?;
        self.word("h")?;
        self.expect("(")?;
        let tag = if self.peek().starts_with(['\'', '"']) {
            self.string()?
        } else {
            let name = self.name()?;
            if !self.tags.contains(name) {
                return None;
            }
            name.to_owned()
        };
        self.expect(",")?;
        Some(tag)
    }

    // Scalar properties only. The caller must consume every supplied key.
    fn props(&mut self) -> Option<BTreeMap<String, String>> {
        let mut props = BTreeMap::new();
        if self.eat("null") {
            return Some(props);
        }
        self.expect("{")?;
        if !self.eat("}") {
            loop {
                let key = if self.peek().starts_with(['\'', '"']) {
                    self.string()?
                } else {
                    self.name()?.to_owned()
                };
                self.expect(":")?;
                let value = match key.as_str() {
                    "title" | "description" | "label" | "tone" => self.text(MAX_LABEL)?,
                    "value" => {
                        let value = self.name()?;
                        let number = value.parse::<u8>().ok()?;
                        if number > 100 || number.to_string() != value {
                            return None;
                        }
                        value.to_owned()
                    }
                    _ => return None,
                };
                if props.insert(key, value).is_some() {
                    return None;
                }
                if self.eat("}") {
                    break;
                }
                self.expect(",")?;
            }
        }
        Some(props)
    }

    fn block(&mut self, depth: usize) -> Option<Block> {
        let kind = self.tag(depth)?;
        let mut props = self.props()?;
        let block = match kind.as_str() {
            "Stack" | "Card" => {
                let mut children = vec![];
                while self.eat(",") {
                    children.push(self.block(depth + 1)?);
                }
                if kind == "Stack" {
                    if children.is_empty() {
                        return None;
                    }
                    Block::Stack { children }
                } else {
                    Block::Card {
                        title: props.remove("title")?,
                        description: props.remove("description"),
                        children,
                    }
                }
            }
            "Heading" | "Text" | "Badge" => {
                self.expect(",")?;
                let text = self.text(if kind == "Text" { 2048 } else { MAX_LABEL })?;
                match kind.as_str() {
                    "Heading" => Block::Heading { text },
                    "Text" => Block::Text { text },
                    _ => {
                        let tone = match props.remove("tone") {
                            Some(tone) => {
                                serde_json::from_value(serde_json::Value::String(tone)).ok()?
                            }
                            None => Tone::Neutral,
                        };
                        Block::Badge { text, tone }
                    }
                }
            }
            "Progress" => Block::Progress {
                label: props.remove("label")?,
                value: props.remove("value")?.parse().ok()?,
            },
            "List" => {
                let mut items = vec![];
                while self.eat(",") {
                    if self.tag(depth + 1)? != "ListItem" {
                        return None;
                    }
                    let mut row = self.props()?;
                    items.push(Item {
                        title: row.remove("title")?,
                        description: row.remove("description"),
                    });
                    if !row.is_empty() {
                        return None;
                    }
                    self.expect(")")?;
                }
                if items.is_empty() {
                    return None;
                }
                Block::List {
                    label: props.remove("label"),
                    items,
                }
            }
            _ => return None,
        };
        self.expect(")")?;
        props.is_empty().then_some(block)
    }
}
