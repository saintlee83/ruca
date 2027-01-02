//! Decode only published snapshots. The remote file name is a label, never
//! a path to open. No raw document or external target leaves this worker.
use super::{
    Checked, Document, Location, Mode, PAGE_SIZE, PREVIEW_LIMIT, Page, Request, Row, View,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_artifacts::{MAX_BYTES, MAX_CHUNK, preview::Preview};
use ruca_remote::{ArtifactQuery, RuntimeRequest};
use ruca_sessions::Uuid;
use serde::Deserialize;
use serde_json::Value;
use std::future::Future;

pub(super) const CHANGED: &str =
    "This publication changed or is no longer shared. Refresh the list.";
const BAD: &str = "The host returned an incomplete or invalid artifact.";
const DENIED: &str = "The host must share artifacts for this worktree.";
const LIMIT: &str = "Desktop previews accept documents up to 512 KiB.";
const TEXT_BYTES: usize = 4096;

pub(in crate::remote) fn runtime(reply: &Value) -> Option<&str> {
    reply["_meta"]["runtimeId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control))
}

fn result<'a>(reply: &'a Value, location: &Location) -> Result<&'a Value, &'static str> {
    if reply["ok"] != true {
        return Err(match reply["error"]["code"].as_str() {
            Some("permission_denied") => DENIED,
            Some("not_found" | "conflict") => CHANGED,
            _ => "Could not read artifacts. Check the host and its permissions.",
        });
    }
    if runtime(reply) != Some(location.runtime.as_str()) || reply.get("streaming").is_some() {
        return Err(CHANGED);
    }
    Ok(&reply["result"])
}

fn row(value: &Value) -> Result<Row, &'static str> {
    let row = Row::deserialize(value).map_err(|_| BAD)?;
    let short = |s: &str| s.len() <= 512 && !s.chars().any(char::is_control);
    if !Uuid::parse_str(&row.slug).is_ok_and(|id| !id.is_nil() && id.to_string() == row.slug)
        || !(1..=i64::MAX as u64).contains(&row.revision)
        || !(1..=MAX_BYTES as u64).contains(&row.byte_size)
        || !matches!(row.content_type.as_str(), "text/html" | "text/markdown")
        || !short(&row.file_name)
        || matches!(row.file_name.as_str(), "" | "." | "..")
        || row.file_name.contains(['/', '\\'])
        || row.title.as_deref().is_some_and(|s| !short(s))
        || [&row.created_at, &row.updated_at]
            .iter()
            .any(|s| s.is_empty() || !short(s))
    {
        return Err(BAD);
    }
    Ok(row)
}

fn list(value: &Value, location: &Location) -> Result<Page, &'static str> {
    let page = &value["page"];
    let array = page["artifacts"]
        .as_array()
        .filter(|a| a.len() <= PAGE_SIZE)
        .ok_or(BAD)?;
    let rows = array.iter().map(row).collect::<Result<Vec<_>, _>>()?;
    let mut last = location.cursors.last();
    for item in &rows {
        if last.is_some_and(|previous| previous >= &item.slug) {
            return Err(BAD);
        }
        last = Some(&item.slug);
    }
    let next = match page.get("nextCursor") {
        Some(Value::Null) => None,
        // The host allows up to 256 publications per worktree.
        Some(Value::String(cursor))
            if rows.len() == PAGE_SIZE
                && last == Some(cursor)
                && location.cursors.len() + 1 < 256 / PAGE_SIZE =>
        {
            Some(cursor.clone())
        }
        _ => return Err(BAD),
    };
    Ok(Page { rows, next })
}

fn verify(reply: &Value, location: &Location, expected: &Row) -> Result<(), &'static str> {
    let actual = row(&result(reply, location)?["artifact"])?;
    if &actual == expected {
        Ok(())
    } else {
        Err(CHANGED)
    }
}

fn append(
    value: &Value,
    expected: &Row,
    bytes: &mut Vec<u8>,
    length: u32,
) -> Result<(), &'static str> {
    let chunk = &value["chunk"];
    let next = bytes.len() as u64 + u64::from(length);
    let has_next = next < expected.byte_size;
    if chunk["slug"] != expected.slug
        || chunk["revision"] != expected.revision
        || chunk["byteSize"] != expected.byte_size
        || chunk["offset"] != bytes.len()
        || !chunk.get("nextOffset").is_some_and(|v| {
            if has_next {
                v.as_u64() == Some(next)
            } else {
                v.is_null()
            }
        })
    {
        return Err(CHANGED);
    }
    let body = chunk["dataBase64"]
        .as_str()
        .filter(|s| s.len() == (length as usize).div_ceil(3) * 4)
        .ok_or(BAD)?;
    let data = STANDARD.decode(body).map_err(|_| BAD)?;
    if data.len() != length as usize {
        return Err(BAD);
    }
    bytes.extend(data);
    Ok(())
}

fn preview(selected: Row, bytes: Vec<u8>) -> Result<Document, &'static str> {
    // A UTF-8 scalar may straddle two 64 KiB RPC replies.
    let source = String::from_utf8(bytes).map_err(|_| BAD)?;
    if source.contains('\0') {
        return Err(BAD);
    }
    let static_text = Preview::parse(&source, selected.content_type == "text/markdown");
    let (text, clipped) = static_text.plain_text(PREVIEW_LIMIT);
    let mut pages = Vec::new();
    let mut rest = text.as_str();
    while !rest.is_empty() {
        let mut end = rest.floor_char_boundary(TEXT_BYTES.min(rest.len()));
        if end < rest.len()
            && let Some(line) = rest[..end].rfind('\n')
            && line >= TEXT_BYTES / 2
        {
            end = line + 1;
        }
        pages.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    Ok(Document {
        selected,
        pages,
        clipped,
    })
}

pub(in crate::remote) async fn fetch<F>(
    request: Request,
    send: impl FnMut(RuntimeRequest) -> F,
) -> Result<(View, Checked), &'static str>
where
    F: Future<Output = Result<Value, &'static str>>,
{
    fetch_at(request, send, Checked::now).await
}

/// The host may have checked access as early as the start of its request.
/// Carry that time through delivery, including time spent waiting for the UI.
pub(super) async fn fetch_at<F>(
    request: Request,
    mut send: impl FnMut(RuntimeRequest) -> F,
    now: impl Fn() -> Checked,
) -> Result<(View, Checked), &'static str>
where
    F: Future<Output = Result<Value, &'static str>>,
{
    let location = request.location;
    let mut query = |operation| {
        send(RuntimeRequest::Artifact {
            worktree: location.worktree.clone(),
            operation,
        })
    };
    let (selected, check_only) = match request.mode {
        Mode::List => {
            let checked = now();
            let reply = query(ArtifactQuery::List {
                cursor: location.cursors.last().cloned(),
                limit: PAGE_SIZE as u32,
            })
            .await?;
            let page = list(result(&reply, &location)?, &location)?;
            checked.age(now())?;
            return Ok((View::List(page), checked));
        }
        Mode::Open(selected) => (selected, false),
        Mode::Check(selected) => (selected, true),
    };
    if selected.byte_size > PREVIEW_LIMIT as u64 {
        return Err(LIMIT);
    }
    let show = || ArtifactQuery::Show {
        slug: selected.slug.clone(),
    };
    let checked = now();
    verify(&query(show()).await?, &location, &selected)?;
    checked.age(now())?;
    if check_only {
        return Ok((View::Current, checked));
    }
    let size = selected.byte_size as usize;
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        let length = MAX_CHUNK.min((size - bytes.len()) as u32);
        let chunk = query(ArtifactQuery::Read {
            slug: selected.slug.clone(),
            revision: selected.revision,
            offset: bytes.len() as u64,
            length,
        })
        .await?;
        append(result(&chunk, &location)?, &selected, &mut bytes, length)?;
    }
    let document = preview(*selected, bytes)?;
    // Publication or access may have changed while reading or parsing.
    let checked = now();
    let last = query(ArtifactQuery::Show {
        slug: document.selected.slug.clone(),
    })
    .await?;
    verify(&last, &location, &document.selected)?;
    checked.age(now())?;
    Ok((View::Document(Box::new(document)), checked))
}
