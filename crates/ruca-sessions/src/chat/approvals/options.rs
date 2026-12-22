//! Only a routable, bounded, one-off choice may be shown to a person.
//! Do not persist raw tool parameters, diffs, paths or arbitrary label text.
use super::{Choice, Value};
use std::collections::BTreeSet;

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

fn display(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        !s.trim().is_empty()
            && s.len() <= 1024
            && !s.chars().any(|c| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
    })
}

pub(super) fn parse(native: &str, body: &Value) -> Option<(String, Vec<Choice>)> {
    let tool = &body["toolCall"];
    if body["sessionId"] != native || !valid_id(tool["toolCallId"].as_str()?) {
        return None;
    }
    let title = display(&tool["title"])?;
    let options = body["options"].as_array()?;
    if options.len() > 16 {
        return None;
    }
    let mut ids = BTreeSet::new();
    let mut kinds = BTreeSet::new();
    let mut choices = Vec::new();
    for option in options {
        let id = option["optionId"].as_str()?;
        if !valid_id(id) || !ids.insert(id) {
            return None;
        }
        let kind = option["kind"].as_str()?;
        let name = match kind {
            "reject_once" => "Reject once",
            "allow_once" => "Allow once",
            _ => continue,
        };
        // Identity and intent must be unambiguous. Never let a provider's
        // arbitrary display name label an allow as a denial or vice versa.
        if !kinds.insert(kind) || display(&option["name"]).is_none() {
            return None;
        }
        choices.push(Choice {
            option_id: id.to_owned(),
            name: name.into(),
            kind: kind.to_owned(),
        });
    }
    (!choices.is_empty()).then(|| (title.to_owned(), choices))
}
