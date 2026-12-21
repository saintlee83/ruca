//! Parse definitions as inert data. Never infer a public name from an
//! executable path, package argument or URL containing private identifiers.
use super::{BAD_PASTE, Fault, Value, document, inventory::Item, json};
use std::collections::BTreeSet;

fn free(base: &str, taken: &mut BTreeSet<String>) -> String {
    let mut name = base.to_owned();
    let mut count = 2;
    while !taken.insert(name.clone()) {
        let suffix = format!("-{count}");
        name = format!("{}{}", &base[..base.len().min(64 - suffix.len())], suffix);
        count += 1;
    }
    name
}

fn item(name: &str, raw: &Value) -> Result<Item, Fault> {
    if [
        "credential",
        "id",
        "workspaces",
        "agentsOff",
        "sharedProcess",
    ]
    .iter()
    .any(|k| raw.get(*k).is_some())
    {
        return Err(BAD_PASTE);
    }
    Item::parse(name, raw).map_err(|_| BAD_PASTE)
}
fn block(text: &str) -> Result<Vec<Item>, Fault> {
    let wrapped;
    let text = if text.starts_with('"') {
        wrapped = format!("{{{text}}}");
        &wrapped
    } else {
        text
    };
    let doc = document::parse(text.as_bytes()).map_err(|_| BAD_PASTE)?;
    let root = doc.value.as_object().ok_or(BAD_PASTE)?;
    let mut items = Vec::new();
    if root.contains_key("mcpServers") || root.contains_key("servers") {
        if root.len() != 1 {
            return Err(BAD_PASTE);
        }
        let named = root
            .values()
            .next()
            .and_then(Value::as_object)
            .ok_or(BAD_PASTE)?;
        for name in doc.names {
            items.push(item(&name, named.get(&name).ok_or(BAD_PASTE)?)?);
        }
    } else if ["command", "url", "httpUrl", "serverUrl"]
        .iter()
        .any(|k| root.get(*k).is_some_and(Value::is_string))
    {
        items.push(item(
            doc.value["name"].as_str().unwrap_or("tool"),
            &doc.value,
        )?);
    } else {
        for (name, value) in root {
            items.push(item(name, value)?);
        }
    }
    Ok(items)
}

// No shell grammar, substitutions, file input or environment lookups.
fn words(line: &str) -> Result<Vec<String>, Fault> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
            started = true;
        } else if quote.is_none() && ch.is_whitespace() {
            if started {
                out.push(std::mem::take(&mut word));
                started = false;
            }
        } else if ch == '\\' && quote != Some('\'') && !cfg!(windows) {
            word.push(chars.next().ok_or(BAD_PASTE)?);
            started = true;
        } else {
            if ch.is_control()
                || (quote != Some('\'') && matches!(ch, '$' | '\x60'))
                || (quote.is_none() && matches!(ch, ';' | '|' | '&' | '>' | '<' | '(' | ')'))
            {
                return Err(BAD_PASTE);
            }
            word.push(ch);
            started = true;
        }
    }
    if quote.is_some() {
        return Err(BAD_PASTE);
    }
    if started {
        out.push(word)
    }
    if out.is_empty() || out.len() > 80 {
        return Err(BAD_PASTE);
    }
    Ok(out)
}

fn definition(name: &str, words: &[String], transport: Option<&str>) -> Result<Item, Fault> {
    let (first, args) = words.split_first().ok_or(BAD_PASTE)?;
    if first.contains("://") {
        if !args.is_empty() || transport == Some("stdio") {
            return Err(BAD_PASTE);
        }
        item(name, &json!({"url":first}))
    } else {
        if transport == Some("http")
            || first.starts_with('-')
            || first.contains('=')
            || first.starts_with(['[', '{'])
            || first.starts_with("http:")
            || first.starts_with("https:")
        {
            return Err(BAD_PASTE);
        }
        item(name, &json!({"command":first,"args":args}))
    }
}
fn line(text: &str) -> Result<Item, Fault> {
    if text
        .split_once("://")
        .is_some_and(|(scheme, _)| matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http"))
    {
        return item("tool", &json!({"url":text}));
    }
    let words = words(text)?;
    let [client, kind, action, more @ ..] = words.as_slice() else {
        if matches!(words.first().map(String::as_str), Some("claude" | "codex"))
            && words.get(1).is_some_and(|v| v == "mcp")
        {
            return Err(BAD_PASTE);
        }
        return definition("tool", &words, None);
    };
    if !matches!(client.as_str(), "claude" | "codex") || kind != "mcp" {
        return definition("tool", &words, None);
    }
    if client == "claude" && action == "add-json" {
        let [name, data] = more else {
            return Err(BAD_PASTE);
        };
        return item(
            name,
            &document::parse(data.as_bytes())
                .map_err(|_| BAD_PASTE)?
                .value,
        );
    }
    if action != "add" {
        return Err(BAD_PASTE);
    }
    let mut rest = more;
    let mut transport = None;
    if let [flag, value, after @ ..] = rest
        && matches!(flag.as_str(), "-t" | "--transport")
    {
        if !matches!(value.as_str(), "http" | "stdio") {
            return Err(BAD_PASTE);
        }
        transport = Some(value.as_str());
        rest = after;
    }
    let (name, rest) = rest.split_first().ok_or(BAD_PASTE)?;
    let args = match rest {
        [flag, args @ ..] if flag == "--" => args,
        [flag, args @ ..] if flag == "--url" && transport.is_none() => {
            transport = Some("http");
            args
        }
        _ => rest,
    };
    definition(name, args, transport)
}
pub(super) fn parse(source: &str, mut taken: BTreeSet<String>) -> Result<Vec<Value>, Fault> {
    let text = source.trim();
    let items = if text.starts_with(['{', '[']) || text.starts_with('"') && text.contains("\":") {
        block(text)?
    } else {
        let mut seen = BTreeSet::new();
        text.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#') && seen.insert(*s))
            .map(|s| line(s.strip_prefix("$ ").unwrap_or(s)))
            .collect::<Result<Vec<_>, _>>()?
    };
    if items.is_empty() || items.len() > 64 {
        return Err(BAD_PASTE);
    }
    Ok(items
        .into_iter()
        .map(|mut item| {
            item.name = free(&item.name, &mut taken);
            item.summary()
        })
        .collect())
}
