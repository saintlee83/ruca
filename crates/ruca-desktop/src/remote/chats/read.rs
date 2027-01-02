//! Decode only the approved fields. An earlier page, changed session or
//! different runtime is never a continuation of the current selection.
use super::*;
use ruca_remote::{
    Offer, RuntimeRequest,
    agent_chat::{Command, Request as Chat},
    terminal_follow::{Route, screen_binding},
    watch,
};
use serde_json::Value;
use std::{collections::BTreeSet, future::Future};

const MAX_NUMBER: u64 = 9_007_199_254_740_991;
const MAX_PAGE_BYTES: usize = 4096;

fn sequence(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .filter(|n| (1..=MAX_NUMBER).contains(n))
        .ok_or(INVALID)
}

fn status(value: &Value) -> Result<&'static str> {
    match value.as_str() {
        Some("queued") => Ok("Queued"),
        Some("running") => Ok("Running"),
        Some("completed") => Ok("Completed"),
        Some("failed") => Ok("Failed"),
        Some("interrupted") => Ok("Interrupted"),
        Some("canceled" | "cancelled" | "stopped") => Ok("Cancelled"),
        _ => Err(INVALID),
    }
}

fn program(value: &Value) -> Result<&'static str> {
    match value.as_str() {
        Some("codex") => Ok("Codex"),
        Some("claude") => Ok("Claude"),
        Some("gemini") => Ok("Gemini"),
        Some("opencode") => Ok("OpenCode"),
        Some("copilot") => Ok("Copilot"),
        _ => Err(INVALID),
    }
}

fn identity(v: &Value) -> Result<Identity> {
    let raw = v["sessionId"].as_str().ok_or(INVALID)?;
    let id = Uuid::parse_str(raw)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == raw)
        .ok_or(INVALID)?;
    let workspace = v["worktreeId"]
        .as_str()
        .filter(|id| {
            id.strip_prefix("worktree-").is_some_and(|suffix| {
                suffix.len() == 32
                    && suffix
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
        })
        .ok_or(INVALID)?;
    Ok(Identity {
        id,
        workspace: workspace.to_owned(),
        provider: program(&v["provider"])?,
        created: v["createdMs"]
            .as_u64()
            .filter(|n| *n <= MAX_NUMBER)
            .ok_or(INVALID)?,
    })
}

fn latest(v: &Value) -> Result<Option<(u64, &'static str)>> {
    match v.get("latest") {
        Some(Value::Null) => Ok(None),
        Some(t) => Ok(Some((sequence(&t["turn"])?, status(&t["state"])?))),
        None => Err(INVALID),
    }
}

fn summary(v: &Value) -> Result<Summary> {
    let title = match v.get("title") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if s.encode_utf16().count() <= 96 => {
            let title = ruca_workspace::redact::shown(s);
            (!title.is_empty()).then_some(title)
        }
        _ => return Err(INVALID),
    };
    let latest = latest(v)?;
    Ok(Summary {
        chat: identity(v)?,
        title,
        latest,
    })
}

fn list(v: &Value) -> Result<Body> {
    let rows = v["chats"]
        .as_array()
        .filter(|a| a.len() <= 128)
        .ok_or(INVALID)?;
    let mut seen = BTreeSet::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let entry = summary(row)?;
        if !seen.insert(entry.chat.id) {
            return Err(INVALID);
        }
        result.push(entry);
    }
    Ok(Body::List(result))
}

fn version(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn turns(v: &Value, completed: Option<(u64, &'static str, u64)>) -> Result<Body> {
    if v["owner"] != "native" || v["phase"] != "idle" || !v["operationId"].is_null() {
        return Err(CHANGED);
    }
    let summary = summary(v)?;
    let rows = v["turns"]
        .as_array()
        .filter(|rows| rows.len() <= PAGE)
        .ok_or(INVALID)?;
    let mut before = v["afterTurn"]
        .as_u64()
        .filter(|n| *n <= MAX_NUMBER)
        .ok_or(INVALID)?;
    let mut turns = Vec::with_capacity(rows.len());
    for row in rows {
        let number = sequence(&row["turn"])?;
        if number <= before {
            return Err(CHANGED);
        }
        before = number;
        let state = status(&row["state"])?;
        let prompt = row["prompt"].as_bool().ok_or(INVALID)?;
        let answer = row["answer"].as_bool().ok_or(INVALID)?;
        let version = match row.get("version") {
            Some(Value::String(s)) if version(s) && !matches!(state, "Running" | "Queued") => {
                Some(s.clone())
            }
            Some(Value::Null) if !prompt && !answer => None,
            _ => return Err(INVALID),
        };
        turns.push(Turn {
            number,
            state,
            version,
            prompt,
            answer,
        });
    }
    if summary.latest != turns.last().map(|t| (t.number, t.state)) {
        return Err(CHANGED);
    }
    if let Some((n, outcome, finished)) = completed
        && !turns
            .iter()
            .zip(rows)
            .any(|(t, row)| t.number == n && row["finishedMs"] == finished && t.state == outcome)
    {
        return Err("The watched turn is no longer visible. Refresh the conversation.");
    }
    Ok(Body::Chat(Conversation {
        summary,
        turns,
        completed: completed.map(|(n, state, _)| (n, state)),
        earlier: v["more"].as_bool().ok_or(INVALID)?,
        servers: v["mcpStatus"].as_bool().ok_or(INVALID)?,
        questions: v["canSkipAsyncQuestions"] == true && v["provider"] == "codex",
    }))
}

fn display_control(c: char) -> bool {
    c.is_control() && !matches!(c, '\n' | '\t')
        || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}

fn message(m: &Message, v: &Value) -> Result<Body> {
    let part = match m.part {
        Part::Prompt => "prompt",
        Part::Answer => "answer",
    };
    let offset = m.offsets.last().copied().unwrap_or(0);
    let content = v["contentVersion"]
        .as_str()
        .filter(|s| version(s))
        .ok_or(INVALID)?;
    let page = &v["page"];
    if v["part"] != part
        || v["version"] != m.version
        || v["turn"] != m.turn
        || status(&v["state"])? != m.state
        || matches!(m.state, "Running" | "Queued")
        || m.content_version
            .as_deref()
            .is_some_and(|expected| content != expected)
        || (offset > 0 && m.content_version.is_none())
        || page["offset"] != offset
    {
        return Err(CHANGED);
    }
    let raw = page["text"]
        .as_str()
        .filter(|s| s.len() <= MAX_PAGE_BYTES && !s.chars().any(display_control))
        .ok_or(INVALID)?;
    let end = offset.checked_add(raw.len()).ok_or(INVALID)?;
    let more = page["more"].as_bool().ok_or(INVALID)?;
    if page["next"] != end
        || end > 1024 * 1024
        || (offset > 0 && raw.is_empty())
        || (more && (raw.len() < MAX_PAGE_BYTES - 3 || end == 1024 * 1024))
    {
        return Err(INVALID);
    }
    // The host masks the complete selected message before slicing. Do
    // not trim indentation or reinterpret a token fragment at this edge.
    Ok(Body::Text(Text {
        text: raw.to_owned(),
        content_version: content.to_owned(),
        end,
        more,
    }))
}

fn servers(v: &Value) -> Result<Body> {
    if v["runtimeChecked"] != false || v["status"] != "ok" {
        return Err(INVALID);
    }
    let latest = latest(v)?;
    let reported = v["reported"].as_bool().ok_or(INVALID)?;
    if reported && latest.is_none() {
        return Err(INVALID);
    }
    let rows = v["servers"]
        .as_array()
        .filter(|a| a.len() <= 256)
        .ok_or(INVALID)?;
    if !reported {
        return if rows.is_empty() {
            Ok(Body::Servers(latest, None))
        } else {
            Err(INVALID)
        };
    }
    let mut names = Vec::with_capacity(rows.len());
    for row in rows {
        let used = row["used"].as_bool().ok_or(INVALID)?;
        let state = match row["status"].as_str() {
            Some("connected") => "Connected",
            Some("pending") => "Pending",
            Some("needs-auth") => "Sign-in required",
            Some("failed") => "Failed",
            Some("disabled") => "Disabled",
            Some("unreported") if used => "Used · connection unreported",
            Some("unreported") => "Unreported",
            _ => return Err(INVALID),
        };
        names.push(state);
    }
    Ok(Body::Servers(latest, Some(names)))
}

fn programs(event: &Value) -> Result<Body> {
    let records = event["agents"]
        .as_array()
        .filter(|a| a.len() <= 5)
        .ok_or(INVALID)?;
    let mut list = Vec::with_capacity(records.len());
    for v in records {
        let name = if v["agent"] == "opencode2" {
            "OpenCode 2"
        } else {
            program(&v["agent"])?
        };
        let status = match v["chatProgram"].as_str() {
            Some("available") => "Available",
            Some("unknown") => "Unverified",
            Some("missing") => "Missing",
            _ => return Err(INVALID),
        };
        list.push((name, status));
    }
    Ok(Body::Programs(list))
}

fn completion(chat: &Identity, event: &Value) -> Result<(u64, &'static str, u64)> {
    let t = &event["completion"];
    if event["type"] != "completion"
        || t["sessionId"] != chat.id.to_string()
        || t["scope"]["workspaceId"] != chat.workspace
    {
        return Err(CHANGED);
    }
    let turn = t["turnId"]
        .as_str()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| (1..=MAX_NUMBER).contains(n))
        .ok_or(INVALID)?;
    let state = match t["outcome"].as_str() {
        Some("success") => "Completed",
        Some("failure") => "Failed",
        Some("cancellation") => "Cancelled",
        _ => return Err(INVALID),
    };
    Ok((turn, state, sequence(&t["completedAt"])?))
}

impl Request {
    fn operation(&self) -> Result<RuntimeRequest> {
        let Some(id) = self.page.chat() else {
            return Ok(RuntimeRequest::ChatList);
        };
        let command = match &self.page {
            Page::Questions(_) if id.provider == "Codex" => Command::AsyncQuestions {},
            Page::Skip(_, item)
                if id.provider == "Codex" && ruca_remote::agent_chat::valid_async_item(item) =>
            {
                Command::SkipAsyncQuestions {
                    item_id: item.clone(),
                }
            }
            Page::Servers(_) => Command::McpStatus {
                operation: Default::default(),
            },
            Page::Message(m) if m.offsets.is_empty() || m.content_version.is_some() => {
                Command::ReadTurn {
                    turn: m.turn,
                    version: m.version.clone(),
                    content_version: m.content_version.clone(),
                    part: m.part,
                    offset: m.offsets.last().copied().unwrap_or(0),
                }
            }
            Page::Chat(_) | Page::Await(..) => Command::HandoffStatus {},
            _ => return Err(CHANGED),
        };
        Ok(RuntimeRequest::Chat(Box::new(Chat {
            chat: id.id,
            command,
        })))
    }

    pub(super) fn decode(
        &self,
        reply: &Value,
        binding: [u8; 32],
        checked: (Instant, SystemTime),
        done: Option<(u64, &'static str, u64)>,
    ) -> Result<View> {
        if reply["ok"] != true {
            return Err(match reply["error"]["code"].as_str() {
                Some("permission_denied") if matches!(self.page, Page::Message(_)) => {
                    "The selected message or access changed. Go back to turns and select it again."
                }
                Some("permission_denied") => DENIED,
                Some("question_private") => {
                    "The card cannot be displayed safely here. Review it on the host."
                }
                Some("question_changed") => {
                    "The question changed. Refresh to review the current card."
                }
                Some("conflict") => CHANGED,
                _ => "This view needs a current Ruca host with personal chat sharing enabled.",
            });
        }
        let runtime = crate::remote::inspect::runtime_id(reply)
            .ok_or(INVALID)?
            .to_owned();
        let host = Host { runtime, binding };
        if reply.get("streaming").is_some()
            || self.host.as_ref().is_some_and(|prior| prior != &host)
        {
            return Err(CHANGED);
        }
        let data = &reply["result"];
        if let Some(id) = self.page.chat()
            && (self.host.is_none()
                || (!matches!(self.page, Page::Skip(..)) && *id != identity(data)?))
        {
            return Err(CHANGED);
        }
        let body = match &self.page {
            Page::List => list(data)?,
            Page::Chat(_) | Page::Await(..) => turns(data, done)?,
            Page::Message(m) => message(m, data)?,
            Page::Servers(_) => servers(data)?,
            Page::Questions(id) => questions::decode(id, data)?,
            Page::Skip(..) if *data == serde_json::json!({"ok":true}) => Body::Skipped,
            Page::Skip(..) => return Err("No confirmed result. Refresh the question card."),
            Page::Programs => return Err(INVALID),
        };
        Ok(View {
            host,
            visit: self.visit,
            body,
            checked,
        })
    }
}

pub(in crate::remote) async fn fetch<F>(
    request: Request,
    offer: Offer,
    ssh: &str,
    ctx: &egui::Context,
    query: impl FnOnce(Offer, RuntimeRequest) -> F,
) -> Result<View>
where
    F: Future<Output = Result<Value>>,
{
    let binding = screen_binding(&offer);
    if request.page.chat().is_some() && request.host.is_none() {
        return Err(CHANGED);
    }
    if request
        .host
        .as_ref()
        .is_some_and(|prior| prior.binding != binding)
    {
        return Err(CHANGED);
    }
    let route = if ssh.is_empty() {
        Route::Direct
    } else {
        Route::Ssh(ssh)
    };
    let done = match &request.page {
        Page::Programs => {
            let checked = (Instant::now(), SystemTime::now());
            let result = watch::agent_view(offer, route, watch::AgentView::Programs, || {});
            let (runtime, event) = tokio::time::timeout(Duration::from_secs(40), result)
                .await
                .map_err(|_| "The program list timed out.")?
                .map_err(|_| "The host must share selected chat programs.")?;
            let host = Host { runtime, binding };
            if request.host.as_ref().is_some_and(|prior| prior != &host) {
                return Err(CHANGED);
            }
            return Ok(View {
                host,
                visit: request.visit,
                checked,
                body: programs(&event)?,
            });
        }
        Page::Await(chat, pending) => {
            let runtime = &request.host.as_ref().ok_or(CHANGED)?.runtime;
            let wait = watch::agent_view(
                offer.clone(),
                route,
                watch::AgentView::NextCompletion {
                    session: chat.id,
                    runtime,
                },
                || {
                    pending.store(true, Ordering::Release);
                    ctx.request_repaint();
                },
            );
            let (_, event) = tokio::time::timeout(Duration::from_secs(180), wait)
                .await
                .map_err(|_| "The watch timed out. Refresh to check for missed completions.")?
                .map_err(
                    |_| "The completion watch stopped. Check the connection and chat permission.",
                )?;
            Some(completion(chat, &event)?)
        }
        _ => None,
    };
    let checked = (Instant::now(), SystemTime::now());
    let result =
        tokio::time::timeout(Duration::from_secs(40), query(offer, request.operation()?)).await;
    let reply = if matches!(request.page, Page::Skip(..)) {
        result
            .ok()
            .and_then(Result::ok)
            .ok_or("The skip was not confirmed. Refresh the question card before deciding again.")?
    } else {
        result.map_err(|_| "The chat request timed out.")??
    };
    request.decode(&reply, binding, checked, done)
}
