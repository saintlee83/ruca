//! A narrow subset of Claude's can_use_tool protocol. Keep the original input
//! only in memory. The caller can choose an option, never supply tool arguments.
use super::{Choice, Offer};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) struct Card {
    pub question: String,
    pub header: Option<String>,
    pub options: Vec<Choice>,
}

pub(super) fn identifier(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    })
}

fn text(input: &Value, limit: usize) -> Option<String> {
    let raw = input.as_str()?;
    (!raw.is_empty()
        && raw.len() <= limit
        && raw.trim() == raw
        && !raw
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')))
    .then(|| raw.to_owned())
}

fn only(value: &Value, names: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.keys().all(|k| names.contains(&k.as_str())))
}

pub(super) fn card(input: &Value) -> Option<Card> {
    if !only(input, &["questions"]) {
        return None;
    }
    let [q] = input["questions"].as_array()?.as_slice() else {
        return None;
    };
    if !only(q, &["question", "header", "multiSelect", "options"])
        || q.get("multiSelect").is_some_and(|flag| flag != false)
    {
        return None;
    }
    let question = text(&q["question"], 1024)?;
    let header = match q.get("header") {
        Some(v) => Some(text(v, 128)?),
        None => None,
    };
    let raw = q["options"].as_array()?;
    if !(2..=4).contains(&raw.len()) {
        return None;
    }
    let mut labels = BTreeSet::new();
    let mut options = Vec::new();
    for (index, entry) in raw.iter().enumerate() {
        if !only(entry, &["label", "description"]) {
            return None;
        }
        let label = text(&entry["label"], 256)?;
        if !labels.insert(label.clone()) {
            return None;
        }
        let description = match entry.get("description") {
            Some(v) => Some(text(v, 512)?),
            None => None,
        };
        options.push(Choice {
            option_id: format!("q1:choice-{}", index + 1),
            label,
            description,
        });
    }
    Some(Card {
        question,
        header,
        options,
    })
}

pub(super) fn allowed_request(frame: &Value) -> bool {
    let request = &frame["request"];
    request["subtype"] == "can_use_tool"
        && request["tool_name"] == "AskUserQuestion"
        && ["agent_id", "parent_tool_use_id", "mcp_server", "plugin"]
            .iter()
            .all(|key| request[*key].is_null() && frame[*key].is_null())
}

pub(super) fn deny(id: &str, tool: Option<&str>) -> Value {
    match tool {
        Some(tool) => json!({"type":"control_response","response":{
            "subtype":"success","request_id":id,
            "response":{"behavior":"deny","message":"This turn accepts only a single-choice AskUserQuestion.","toolUseID":tool}}}),
        None => json!({"type":"control_response","response":{
            "subtype":"error","request_id":id,"error":"Unsupported control request"}}),
    }
}

pub(super) fn reply(
    id: &str,
    tool: &str,
    mut input: Value,
    offer: &Offer,
    choice: &str,
) -> Option<Value> {
    let current = card(&input)?;
    if current.question != offer.question
        || current.header != offer.header
        || current.options != offer.options
    {
        return None;
    }
    let selected = offer
        .options
        .iter()
        .find(|option| option.option_id == choice)?;
    let answer = match &selected.description {
        Some(detail) => format!("{} — {detail}", selected.label),
        None => selected.label.clone(),
    };
    input["answers"] = json!({(&offer.question):answer});
    Some(json!({"type":"control_response","response":{
        "subtype":"success","request_id":id,
        "response":{"behavior":"allow","updatedInput":input,"toolUseID":tool}}}))
}

pub(super) fn confirmation(frame: &Value, tool: &str, answers: &Value) -> Option<bool> {
    if frame["type"] != "user"
        || frame["message"]["role"] != "user"
        || !frame["parent_tool_use_id"].is_null()
        || !frame["agent_id"].is_null()
    {
        return None;
    }
    let mut results = frame["message"]["content"]
        .as_array()?
        .iter()
        .filter(|b| b["type"] == "tool_result" && b["tool_use_id"] == tool);
    let matched = results.next()?;
    Some(
        results.next().is_none()
            && matched.get("is_error").is_none_or(|v| v == false)
            && frame["tool_use_result"]
                .get("answers")
                .is_none_or(|echo| echo == answers),
    )
}
