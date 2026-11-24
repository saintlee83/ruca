use super::*;
use rusqlite::OpenFlags;
use std::fs;

fn snapshot(path: &Path) -> io::Result<(u64, SystemTime)> {
    for suffix in ["-wal", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::metadata(sidecar) {
            Ok(meta) if meta.len() != 0 => {
                return Err(invalid("use a checkpointed Orca journal or SQLite backup"));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(invalid("journal must be a regular SQLite file"));
    }
    Ok((meta.len(), meta.modified()?))
}

pub(super) fn read(path: &Path, id: &str) -> io::Result<Archive> {
    if !(8..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid("invalid Orca journal session ID"));
    }
    let path = path.canonicalize()?;
    let before = snapshot(&path)?;
    let mut url = url::Url::from_file_path(&path).map_err(|_| invalid("invalid journal path"))?;
    url.set_query(Some("immutable=1&mode=ro"));
    let db = Connection::open_with_flags(
        url.as_str(),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(db_err)?;
    db.set_limit(
        rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
        (2 * MAX_RECORD) as i32,
    )
    .map_err(db_err)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; BEGIN")
        .map_err(db_err)?;
    for name in [
        "agent_session_records",
        "journal_chat_state",
        "journal_items",
    ] {
        let regular: Option<String> = db
            .query_row("SELECT type FROM sqlite_schema WHERE name=?", [name], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_err)?;
        if regular.as_deref() != Some("table") {
            return Err(invalid("unsupported Orca journal schema"));
        }
    }
    let raw: String = db
        .query_row(
            "SELECT record_json FROM agent_session_records WHERE session_id=?
         AND length(CAST(record_json AS BLOB))<=?",
            params![id, MAX_RECORD as i64],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let record: Value = serde_json::from_str(&raw)?;
    if record["sessionId"] != id {
        return Err(invalid("inconsistent Orca journal identity"));
    }
    let provider = Provider::parse(
        record["provider"]
            .as_str()
            .ok_or_else(|| invalid("missing journal provider"))?,
    )?;
    let mut a = Archive::new(provider, "orca");
    a.source.session_id = id.into();
    a.created = Some(timestamp(&record["createdAt"])?);
    a.title = record["conversationName"]
        .as_str()
        .map(|s| s.chars().take(512).collect());
    if let Some(handle) = record["providerHandleChain"]
        .as_array()
        .and_then(|chain| chain.last())
        .map(|link| &link["handle"])
    {
        a.source.provider_session_id = ["nativeId", "sessionId", "threadId"]
            .into_iter()
            .find_map(|field| handle[field].as_str())
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            .map(str::to_owned);
    }
    let epoch: String = db
        .query_row(
            "SELECT epoch FROM journal_chat_state WHERE session_id=?",
            [id],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let has_tail:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='journal_text_tail' AND type='table')",[],|r|r.get(0)).map_err(db_err)?;
    let mut tail = if has_tail {
        Some(db.prepare("SELECT length(CAST(text AS BLOB)),text FROM journal_text_tail WHERE session_id=? AND epoch=? AND item_id=? AND seq>? ORDER BY seq").map_err(db_err)?)
    } else {
        None
    };
    let mut statement=db.prepare("SELECT item_id,message_role,length(CAST(payload_json AS BLOB)),payload_json FROM journal_items
        WHERE session_id=? AND epoch=? AND hidden=0 AND root=1 AND subagent_row=0 AND kind='message' AND message_role IN ('user','assistant') ORDER BY ordinal,sequence,sequence_index,item_id").map_err(db_err)?;
    let mut rows = statement.query(params![id, epoch]).map_err(db_err)?;
    while let Some(row) = rows.next().map_err(db_err)? {
        if row.get::<_, usize>(2).map_err(db_err)? > MAX_RECORD {
            return Err(invalid("journal item exceeds 4 MiB"));
        }
        let key: String = row.get(0).map_err(db_err)?;
        let role: String = row.get(1).map_err(db_err)?;
        let payload: String = row.get(3).map_err(db_err)?;
        let item: Value = serde_json::from_str(&payload)?;
        let body = &item["body"];
        if item["itemId"] != key || body["kind"] != "message" || body["role"] != role {
            return Err(invalid("inconsistent journal item"));
        }
        let blocks = &body["blocks"];
        let mut text = content(blocks, false)?;
        if let Some(q) = tail.as_mut().filter(|_| {
            blocks
                .as_array()
                .is_some_and(|b| b.len() == 1 && b[0]["type"] == "text")
        }) {
            let rev = item["revision"]
                .as_i64()
                .ok_or_else(|| invalid("invalid journal item revision"))?;
            let mut chunks = q.query(params![id, epoch, key, rev]).map_err(db_err)?;
            while let Some(chunk) = chunks.next().map_err(db_err)? {
                let n: usize = chunk.get(0).map_err(db_err)?;
                if n > RESULT_LIMIT.saturating_sub(text.len()) {
                    return Err(invalid("journal text tail exceeds turn limit"));
                }
                text.push_str(
                    chunk
                        .get_ref(1)
                        .map_err(db_err)?
                        .as_str()
                        .map_err(io::Error::other)?,
                );
            }
        }
        a.add(&role, text, timestamp(&item["observedAt"])?)?;
    }
    if snapshot(&path)? != before {
        return Err(invalid(
            "Orca journal changed during import; retry with a snapshot",
        ));
    }
    Ok(a)
}
