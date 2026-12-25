//! Ordinary text cards only. Keep exact byte boundaries even when a prompt
//! itself contains the batch separator, headings, or multibyte text.
use super::super::{BatchItem, PROMPT_LIMIT, Queued, Uuid, invalid, validate};
use crate::chat::files;
use std::{collections::BTreeSet, io, ops::Range};

pub(super) struct Body {
    pub prompt: String,
    pub fragments: Vec<Range<usize>>,
}

pub(super) fn check_ids(items: &[BatchItem], request: Uuid) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    if request.is_nil()
        || !(2..=128).contains(&items.len())
        || items.iter().any(|item| {
            item.id.is_nil() || item.id == request || item.revision == 0 || !seen.insert(item.id)
        })
    {
        return Err(invalid(
            "Select every queued message once, in order, and a distinct request UUID",
        ));
    }
    Ok(())
}

pub(super) fn compose(rows: &[Queued], goal: Option<&str>) -> io::Result<Body> {
    let too_large = || invalid("Combined queued messages exceed the prompt limit");
    let mut prompt = String::new();
    let mut fragments = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        if !row.image_attachments.is_empty() {
            return Err(invalid("Send queued image messages separately"));
        }
        // What tells the agent of them ends a message.
        if !files::split(&row.prompt).1.is_empty() {
            return Err(invalid("Send queued messages with files separately"));
        }
        validate(&row.prompt)?;
        let first = row
            .prompt
            .trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if first.starts_with(['/', '!']) || row.prompt.contains('\0') {
            return Err(invalid("Send provider commands separately"));
        }
        if index != 0 {
            prompt.push_str("\n\n---\n\n");
        }
        prompt.push_str(&format!("Queued #{}\n\n", index + 1));
        let start = prompt.len();
        if start + row.prompt.len() > PROMPT_LIMIT {
            return Err(too_large());
        }
        prompt.push_str(&row.prompt);
        fragments.push(start..prompt.len());
    }
    // run_provider adds the goal once, outside the locally recorded text.
    // Bound both the actual input and the upstream serialized text block.
    let prefix = goal.map_or(0, |v| "Conversation goal:\n\n\nMessage:\n".len() + v.len());
    if prompt.len() + prefix > PROMPT_LIMIT
        || serde_json::to_vec(&serde_json::json!([{"type":"text","text":prompt}]))?.len()
            > 256 * 1024
    {
        return Err(too_large());
    }
    Ok(Body { prompt, fragments })
}
