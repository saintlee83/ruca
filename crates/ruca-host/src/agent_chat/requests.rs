//! A current request is a live offer under the existing question or
//! approval grant. Never inspect the desktop's general tool request log.
use super::{Uuid, Value, invalid, io, json};
use ring::digest::{Context, SHA256};

const PIECE: usize = 24 * 1024;

pub(super) fn view(
    id: Uuid,
    kind: &str,
    offers: Vec<impl serde::Serialize>,
    version: Option<Uuid>,
    cursor: Option<u32>,
) -> io::Result<Value> {
    let items = offers
        .into_iter()
        .map(|offer| {
            let mut item = json!(offer);
            item["kind"] = json!(kind);
            item
        })
        .collect::<Vec<_>>();
    let data = serde_json::to_string(&items)?;
    let mut fingerprint = Context::new(&SHA256);
    fingerprint.update(id.as_bytes());
    fingerprint.update(kind.as_bytes());
    fingerprint.update(data.as_bytes());
    let current = uuid::Builder::from_custom_bytes(
        fingerprint.finish().as_ref()[..16]
            .try_into()
            .map_err(io::Error::other)?,
    )
    .into_uuid();
    let marker = json!({"contract":ruca_remote::agent_chat::CURRENT_REQUESTS,
        "sessionId":id,"version":current});
    // A single CLI read returns the bounded, ready-to-use cards. With a
    // version, a client can revalidate or page the exact same projection.
    let Some(version) = version else {
        if cursor.is_some() {
            return Err(invalid());
        }
        return Ok(json!({"marker":marker,"items":items}));
    };
    if version != current {
        return Ok(json!({"marker":marker,"json":"","restart":true,"nextCursor":0}));
    }
    // Cursors count UTF-16 code units. Never split a surrogate pair.
    let start = cursor.unwrap_or_default() as usize;
    let mut offset = 0;
    let mut from = None;
    for (index, ch) in data.char_indices() {
        if offset == start {
            from = Some(index);
        }
        if offset + ch.len_utf16() > start.saturating_add(PIECE) {
            return Ok(
                json!({"marker":marker,"json":&data[from.ok_or_else(invalid)?..index],"nextCursor":offset}),
            );
        }
        offset += ch.len_utf16();
    }
    Ok(json!({"marker":marker,"json":&data[from.ok_or_else(invalid)?..],"nextCursor":null}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_request_pieces_preserve_unicode_and_expired_offers_cannot_be_replayed()
    -> io::Result<()> {
        let chat = Uuid::new_v4();
        let pending = vec![json!({"itemId":Uuid::new_v4(),"question":"🙂".repeat(PIECE)})];
        let read = |version, cursor| view(chat, "question", pending.clone(), version, cursor);
        let first = read(None, None)?;
        assert_eq!(first["items"][0]["kind"], "question");
        let version = Some(serde_json::from_value(first["marker"]["version"].clone())?);
        let mut cursor = None;
        let mut body = String::new();
        loop {
            let page = read(version, cursor)?;
            let piece = page["json"].as_str().unwrap();
            assert!(piece.encode_utf16().count() <= PIECE);
            body.push_str(piece);
            cursor = serde_json::from_value(page["nextCursor"].clone())?;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(serde_json::from_str::<Value>(&body)?, first["items"]);
        let middle = body.find('🙂').unwrap() as u32 + 1;
        assert!(read(version, Some(middle)).is_err());
        let expired = view(chat, "question", Vec::<Value>::new(), version, Some(1))?;
        assert_eq!(expired["restart"], true);
        assert_eq!(expired["json"], "");
        assert!(expired.get("items").is_none());
        Ok(())
    }
}
