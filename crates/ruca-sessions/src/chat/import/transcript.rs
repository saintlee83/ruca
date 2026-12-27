use super::*;
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};
use std::fs::File;

struct Message {
    role: &'static str,
    text: String,
    at: u64,
}

fn object(value: &Value) -> io::Result<()> {
    if value.is_object() {
        Ok(())
    } else {
        Err(invalid("transcript record must be an object"))
    }
}

fn id(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("invalid transcript identifier"))
}

fn identity(a: &mut Archive, v: &Value) -> io::Result<()> {
    let source = id(v)?
        .parse::<Uuid>()
        .map_err(|_| invalid("invalid provider transcript session UUID"))?
        .to_string();
    if !a.source.session_id.is_empty() && a.source.session_id != source {
        return Err(invalid("mixed provider session IDs"));
    }
    a.source.provider_session_id = Some(source.clone());
    a.source.session_id = source;
    Ok(())
}

fn lines(bytes: &[u8], mut read: impl FnMut(&Value) -> io::Result<()>) -> io::Result<()> {
    for (index, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if line.len() > MAX_RECORD {
            return Err(invalid("transcript line exceeds 4 MiB"));
        }
        let v = wire::parse(line).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid JSON on transcript line {}", index + 1),
            )
        })?;
        object(&v)?;
        read(&v).map_err(|e| io::Error::new(e.kind(), format!("line {}: {e}", index + 1)))?;
    }
    Ok(())
}

pub(super) fn read(path: &Path, provider: Provider) -> io::Result<Archive> {
    if !path.metadata()?.is_file() {
        return Err(invalid("transcript must be a regular file"));
    }
    let file = File::open(path)?;
    let before = file.metadata()?;
    if !before.is_file() || before.len() > MAX_BYTES as u64 {
        return Err(invalid("transcript must be a regular file up to 64 MiB"));
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if bytes.len() as u64 != before.len()
        || after.len() != before.len()
        || before.modified()? != after.modified()?
    {
        return Err(invalid(
            "transcript changed while reading; retry with a snapshot",
        ));
    }
    let mut a = Archive::new(provider, provider.name());
    match provider {
        Provider::OpenCode => {
            return Err(invalid(
                "OpenCode SQLite import requires --source-session ID",
            ));
        }
        Provider::Copilot | Provider::Unsupported => {
            return Err(invalid("Importing this agent's history is not supported"));
        }
        Provider::Codex => codex(&mut a, &bytes)?,
        Provider::Claude => claude(&mut a, &bytes)?,
        Provider::Gemini => gemini(
            &mut a,
            &bytes,
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("json")),
        )?,
    }
    if a.source.session_id.is_empty() {
        return Err(invalid("transcript has no durable provider session ID"));
    }
    Ok(a)
}

fn recorded_title(value: &Value) -> Option<String> {
    let title = value.as_str()?;
    super::super::vault_titles::display_title(title)?;
    Some(title.chars().take(512).collect())
}

fn codex(a: &mut Archive, bytes: &[u8]) -> io::Result<()> {
    let mut paginated = false;
    // Legacy rollouts can mirror one message as both a response item and a UI event.
    let mut recent: Option<(bool, String, String)> = None;
    lines(bytes, |r| {
        let kind = id(&r["type"])?;
        let p = &r["payload"];
        if kind == "session_meta" && a.source.session_id.is_empty() {
            identity(a, &p["id"])?;
            a.created = Some(timestamp(&r["timestamp"])?);
            a.title = ["thread_name", "threadName"]
                .iter()
                .find_map(|key| recorded_title(&p[key]));
            paginated = p["history_mode"] == "paginated";
            return Ok(());
        }
        let (role, body, event) = match (kind, p["type"].as_str()) {
            ("response_item", Some("message")) if !paginated => match p["role"].as_str() {
                Some(role @ ("user" | "assistant")) => (role, &p["content"], false),
                Some(_) => return Ok(()),
                None => return Err(invalid("missing Codex message role")),
            },
            ("event_msg", Some("item_completed")) if paginated => {
                match p["item"]["type"].as_str() {
                    Some("UserMessage" | "user_message") => ("user", &p["item"]["content"], true),
                    Some("AgentMessage" | "agent_message") => {
                        ("assistant", &p["item"]["content"], true)
                    }
                    // What Codex took out of its message in Plan mode. A legacy rollout still
                    // has it in the message.
                    Some("Plan" | "plan") => (PLAN, &p["item"]["text"], true),
                    _ => return Ok(()),
                }
            }
            ("event_msg", Some("user_message")) if !paginated => ("user", &p["message"], true),
            ("event_msg", Some("agent_message")) if !paginated => {
                ("assistant", &p["message"], true)
            }
            _ => return Ok(()),
        };
        if a.source.session_id.is_empty() {
            return Err(invalid("message before Codex session metadata"));
        }
        let text = content(body, false)?;
        let at = timestamp(&r["timestamp"])?;
        if !paginated
            && recent.as_ref().is_some_and(|(source, last_role, last)| {
                *source != event && last_role == role && last == &text
            })
        {
            recent = None;
            return Ok(());
        }
        if !paginated {
            recent = Some((event, role.to_owned(), text.clone()));
        }
        a.add(role, text, at)
    })
}

fn claude(a: &mut Archive, bytes: &[u8]) -> io::Result<()> {
    let mut generated_title = None;
    lines(bytes, |r| {
        if !r["sessionId"].is_null() {
            identity(a, &r["sessionId"])?;
        }
        let kind = id(&r["type"])?;
        if kind == "custom-title" {
            a.title = recorded_title(&r["customTitle"]);
        } else if kind == "ai-title"
            && let Some(title) = recorded_title(&r["aiTitle"])
        {
            generated_title = Some(title);
        }
        if !matches!(kind, "user" | "assistant") || r["isSidechain"] == true || r["isMeta"] == true
        {
            return Ok(());
        }
        let message = &r["message"];
        if message.get("role").is_some() && message["role"] != kind {
            return Err(invalid("inconsistent Claude message role"));
        }
        if a.source.session_id.is_empty() {
            return Err(invalid("message without Claude session ID"));
        }
        a.add(
            kind,
            content(&message["content"], false)?,
            timestamp(&r["timestamp"])?,
        )
    })?;
    if a.title.is_none() {
        a.title = generated_title;
    }
    Ok(())
}

fn gemini_message(row: &Value) -> io::Result<Option<Message>> {
    object(row)?;
    let role = match row["type"].as_str() {
        Some("user") => "user",
        Some("gemini") => "assistant",
        _ => return Ok(None),
    };
    let text = if row["content"].is_null()
        && role == "assistant"
        && (row["toolCalls"].is_array() || row["thoughts"].is_array())
    {
        String::new()
    } else {
        content(&row["content"], true)?
    };
    Ok(Some(Message {
        role,
        text,
        at: timestamp(&row["timestamp"])?,
    }))
}

fn add_gemini(a: &mut Archive, m: Message) -> io::Result<()> {
    if m.role == "user"
        && m.text.starts_with("<session_context>")
        && m.text.trim_end().ends_with("</session_context>")
    {
        return Ok(());
    }
    a.add(m.role, m.text, m.at)
}

fn gemini(a: &mut Archive, bytes: &[u8], document: bool) -> io::Result<()> {
    if document {
        let obj = wire::parse(bytes)?;
        identity(a, &obj["sessionId"])?;
        a.created = obj.get("startTime").map(timestamp).transpose()?;
        for row in obj["messages"]
            .as_array()
            .ok_or_else(|| invalid("missing Gemini messages array"))?
        {
            if let Some(m) = gemini_message(row)? {
                add_gemini(a, m)?;
            }
        }
        return Ok(());
    }
    // Gemini's JSONL store can replace, reorder and rewind already written messages.
    let mut messages: IndexMap<String, Option<Message>> = IndexMap::new();
    lines(bytes, |r| {
        if let Some(s) = r.get("sessionId") {
            identity(a, s)?;
        }
        if let Some(s) = r.get("startTime") {
            a.created = Some(timestamp(s)?);
        }
        if let Some(set) = r.get("$set") {
            object(set)?;
            if let Some(s) = set.get("sessionId") {
                identity(a, s)?;
            }
        } else if let Some(key) = r.get("$rewindTo") {
            messages.truncate(messages.get_index_of(id(key)?).unwrap_or(0));
        } else if let Some(p) = r.get("$patch") {
            object(p)?;
            let mut apply = |update: &Value| -> io::Result<()> {
                let key = id(&update["id"])?;
                if let (Some(Some(m)), Some(c)) = (messages.get_mut(key), update.get("content")) {
                    m.text = content(c, true)?;
                }
                Ok(())
            };
            if p.get("id").is_some() {
                apply(p)?;
            }
            if let Some(list) = p.get("updates") {
                for change in list
                    .as_array()
                    .ok_or_else(|| invalid("invalid Gemini updates"))?
                {
                    apply(change)?;
                }
            }
            if let Some(list) = p.get("removeIds") {
                let removed: HashSet<&str> = list
                    .as_array()
                    .ok_or_else(|| invalid("invalid Gemini removals"))?
                    .iter()
                    .map(id)
                    .collect::<io::Result<_>>()?;
                messages.retain(|key, _| !removed.contains(key.as_str()));
            }
            if let Some(list) = p.get("orderIds") {
                let order: HashMap<&str, usize> = list
                    .as_array()
                    .ok_or_else(|| invalid("invalid Gemini order"))?
                    .iter()
                    .map(id)
                    .enumerate()
                    .map(|(n, k)| k.map(|s| (s, n)))
                    .collect::<io::Result<_>>()?;
                messages.sort_by(|a, _, b, _| order.get(a.as_str()).cmp(&order.get(b.as_str())));
            }
        } else if r.get("type").is_some() || r.get("id").is_some() {
            messages.insert(id(&r["id"])?.into(), gemini_message(r)?);
        } else if r.get("sessionId").is_none() {
            return Err(invalid("unknown Gemini transcript record"));
        }
        Ok(())
    })?;
    for m in messages.into_values().flatten() {
        add_gemini(a, m)?;
    }
    Ok(())
}
