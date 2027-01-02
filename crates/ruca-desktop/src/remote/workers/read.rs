//! Project only fields required by this view. A run, worker or message
//! returned for a different selection cannot replace the current one.
use super::*;
use ruca_remote::{
    RuntimeRequest,
    orchestration::{Command, Request as RunRequest},
};
use serde_json::Value;
use std::{collections::BTreeSet, future::Future};

impl Request {
    fn command(&self) -> Command {
        let Some(dock) = &self.dock else {
            return Command::List {
                before: self.cursors.last().copied(),
                limit: (PAGE + 1) as u16,
            };
        };
        let Some(chat) = &dock.chat else {
            return Command::Dock {
                run: dock.run,
                before: dock.cursors.last().copied(),
                limit: PAGE as u16,
            };
        };
        Command::PartyOpen {
            run: dock.run,
            address: format!("session:{}", chat.key.session),
            part: chat.part,
            offset: chat.offsets.last().copied(),
        }
    }
}

fn id(value: &Value) -> Result<Uuid> {
    let raw = value.as_str().ok_or(INVALID)?;
    Uuid::parse_str(raw)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == raw)
        .ok_or(INVALID)
}

fn sequence(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .filter(|n| (1..=i64::MAX as u64).contains(n))
        .ok_or(INVALID)
}

fn label(value: &Value) -> Result<String> {
    let raw = value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 8192)
        .ok_or(INVALID)?;
    let text = ruca_workspace::redact::shown(raw);
    Ok(if text.len() > 512 {
        format!("{}…", &text[..text.floor_char_boundary(512)])
    } else {
        text
    })
}

fn status(value: &Value) -> Result<&'static str> {
    match value.as_str() {
        Some("running") => Ok("Running"),
        Some("queued") => Ok("Queued"),
        Some("completed") => Ok("Completed"),
        Some("failed") => Ok("Failed"),
        Some("interrupted") => Ok("Interrupted"),
        Some("canceled" | "cancelled") => Ok("Cancelled"),
        Some("abandoned") => Ok("Abandoned"),
        Some("stopped") => Ok("Stopped"),
        _ => Err(INVALID),
    }
}

fn runs(data: &Value, before: Option<u64>) -> Result<Content> {
    let rows = data["runs"]
        .as_array()
        .filter(|rows| rows.len() <= PAGE + 1)
        .ok_or(INVALID)?;
    let mut last = before;
    let mut ids = BTreeSet::new();
    let mut visible = Vec::with_capacity(PAGE);
    let mut next = None;
    for row in rows {
        let number = sequence(&row["sequence"])?;
        let id = id(&row["id"])?;
        if last.is_some_and(|n| number >= n) || !ids.insert(id) {
            return Err(CHANGED);
        }
        if visible.len() == PAGE {
            next = last;
            break;
        }
        last = Some(number);
        visible.push(Run {
            id,
            objective: label(&row["objective"])?,
            status: match row["state"].as_str() {
                Some("active") => "Active",
                Some("stopping") => "Stopping",
                Some("stopped") => "Stopped",
                _ => return Err(INVALID),
            },
            selected: row["selected"].as_bool().ok_or(INVALID)?,
        });
    }
    Ok(Content::Runs(visible, next))
}

fn workers(data: &Value, dock: &Dock) -> Result<Content> {
    if id(&data["run"]["id"])? != dock.run {
        return Err(CHANGED);
    }
    let rows = data["rows"]
        .as_array()
        .filter(|rows| rows.len() <= PAGE)
        .ok_or(INVALID)?;
    let more = match data.get("nextBefore") {
        Some(Value::Null) => None,
        Some(raw) if rows.len() == PAGE => {
            let next = sequence(raw)?;
            if dock.cursors.last().is_some_and(|n| next >= *n) {
                return Err(CHANGED);
            }
            Some(next)
        }
        _ => return Err(INVALID),
    };
    let mut tasks = BTreeSet::new();
    let mut sessions = BTreeSet::new();
    let mut list = Vec::with_capacity(rows.len());
    for row in rows {
        let dispatch = id(&row["dispatchId"])?;
        let session = id(&row["sessionId"])?;
        if row["kind"] != "worker"
            || row["id"] != row["dispatchId"]
            || !tasks.insert(dispatch)
            || !sessions.insert(session)
        {
            return Err(INVALID);
        }
        list.push(Worker {
            key: Key {
                dispatch,
                session,
                turn: sequence(&row["turn"])?,
            },
            name: label(&row["name"])?,
            status: status(&row["workerState"])?,
            available: matches!(
                row["resourceState"].as_str(),
                Some("active" | "user_requested")
            ),
            kept: row["keptOpen"].as_bool().ok_or(INVALID)?,
        });
    }
    Ok(Content::Workers(
        label(&data["run"]["objective"])?,
        list,
        more,
    ))
}

fn text_page(data: &Value, chat: &Chat, prompt: bool, answer: bool) -> Result<Option<Page>> {
    let Some(part) = chat.part else {
        return if data.get("page").is_none() {
            Ok(None)
        } else {
            Err(INVALID)
        };
    };
    let actual = &data["page"];
    let expected = match part {
        Part::Prompt if prompt => "prompt",
        Part::Answer if answer => "answer",
        _ => return Err(CHANGED),
    };
    let text = actual["text"]
        .as_str()
        .filter(|s| s.len() <= 4096)
        .ok_or(INVALID)?;
    let offset = chat.offsets.last().copied().unwrap_or(0);
    let end = offset.checked_add(text.len()).ok_or(INVALID)?;
    let more = actual["more"].as_bool().ok_or(INVALID)?;
    if actual["part"] != expected
        || actual["offset"] != offset
        || actual["next"] != end
        || (more && text.is_empty())
    {
        return Err(INVALID);
    }
    Ok(Some(Page {
        text: text.to_owned(),
        next: more.then_some(end),
    }))
}

fn conversation(data: &Value, run: Uuid, chat: &Chat) -> Result<Content> {
    if data.get("location") == Some(&Value::Null)
        && data["lost"] == "chat"
        && data.get("page").is_none()
    {
        return Ok(Content::Lost);
    }
    let location = &data["location"];
    let workspace = location["worktreeId"]
        .as_str()
        .filter(|s| {
            s.strip_prefix("worktree-").is_some_and(|key| {
                key.len() == 32
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            })
        })
        .ok_or(INVALID)?;
    let original = id(&location["sessionId"])?;
    if location["kind"] != "chat"
        || id(&location["runId"])? != run
        || id(&location["dispatchId"])? != chat.key.dispatch
        || id(&location["workerSessionId"])? != chat.key.session
        || sequence(&location["turn"])? != chat.key.turn
        || chat
            .identity
            .as_ref()
            .is_some_and(|(id, key)| *id != original || key != workspace)
    {
        return Err(CHANGED);
    }
    let prompt = data["access"]["prompt"].as_bool().ok_or(INVALID)?;
    let answer = data["access"]["answer"].as_bool().ok_or(INVALID)?;
    if answer && location["workerState"] != "completed" {
        return Err(INVALID);
    }
    Ok(Content::Chat(Conversation {
        chat: original,
        workspace: workspace.to_owned(),
        name: label(&location["name"])?,
        status: status(&location["workerState"])?,
        prompt,
        answer,
        page: text_page(data, chat, prompt, answer)?,
    }))
}

pub(in crate::remote) async fn fetch<F>(
    request: Request,
    binding: [u8; 32],
    send: impl FnOnce(RuntimeRequest) -> F,
) -> Result<View>
where
    F: Future<Output = Result<Value>>,
{
    if request.binding.is_some_and(|original| original != binding) {
        return Err("The access link changed. Read Worktrees again.");
    }
    let checked = (Instant::now(), SystemTime::now());
    let operation = RuntimeRequest::Run(Box::new(RunRequest {
        command: request.command(),
        worktree: request.worktree,
    }));
    let reply = send(operation).await?;
    if reply["ok"] != true {
        return Err(match reply["error"]["code"].as_str() {
            Some("permission_denied") => {
                "The host did not share this run, chat or message. Check its permissions."
            }
            _ => "Could not read this worker. Go back and refresh the list.",
        });
    }
    if crate::remote::inspect::runtime_id(&reply) != Some(request.runtime.as_str())
        || reply.get("streaming").is_some()
    {
        return Err(CHANGED);
    }
    let data = &reply["result"];
    let content = match &request.dock {
        None => runs(data, request.cursors.last().copied())?,
        Some(dock) => match &dock.chat {
            None => workers(data, dock)?,
            Some(chat) => conversation(data, dock.run, chat)?,
        },
    };
    Ok(View {
        visit: request.visit,
        binding,
        checked,
        content,
    })
}
