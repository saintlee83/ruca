use super::*;
use crate::{
    Store,
    chat::{Provider, context_usage},
};
use rusqlite::OptionalExtension;
use serde_json::json;

#[test]
fn only_a_cache_of_an_hour_is_followed_until_the_context_is_gone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let chat = chats.create(root.path(), Provider::Claude)?;
    let start = |hour: u64, five: u64, read: u64| {
        json!({"type":"stream_event","ttft_ms":2000,"event":{"type":"message_start","message":{
            "usage":{"cache_read_input_tokens":read,"cache_creation":
                {"ephemeral_1h_input_tokens":hour,"ephemeral_5m_input_tokens":five}}}}})
    };
    let see = |event: Value| -> io::Result<Option<u64>> {
        context_usage::Tracker::new(&chats.db, chat).observe(Provider::Claude, &event);
        chats
            .db
            .query_row("SELECT requested FROM chat_prompt_cache", [], |r| r.get(0))
            .optional()
            .map(Option::flatten)
            .map_err(db_err)
    };
    // The life of a cache that was only read is not known.
    assert_eq!(see(start(0, 0, 9))?, None);
    let at = see(start(9, 0, 0))?.unwrap();
    assert!((now() - 60_000..=now() - 2000).contains(&at));
    chats
        .db
        .execute("UPDATE chat_prompt_cache SET requested=1", [])
        .map_err(db_err)?;
    let mut subagent = start(9, 0, 0);
    subagent["parent_tool_use_id"] = json!("toolu_1");
    assert_eq!(see(subagent)?, Some(1));
    assert!(see(start(0, 0, 9))? >= Some(at), "a read renews it");
    assert_eq!(see(start(9, 1, 0))?, None);
    assert!(see(start(9, 0, 0))?.is_some());
    let boundary = json!({"type":"system","subtype":"compact_boundary"});
    assert_eq!(see(boundary)?, None);
    Ok(())
}
