use super::*;
use crate::Store;

#[test]
fn only_the_eight_latest_original_turns_are_opened_and_rechecked() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Claude)?;
    let key = chat.to_string();
    let target = Target::capture(&chats, chat)?;
    let empty = target.shared_snapshot(&chats, Read::Status)?;
    assert_eq!(empty.value["turns"], json!([]));
    assert!(empty.value["latest"].is_null() && empty.value["title"].is_null());
    for _ in 0..10 {
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,state,created,prompt,answer)
             VALUES(?,?,'completed',1,'user-private','reply-private')",
                params![key, Uuid::new_v4().to_string()],
            )
            .map_err(db_err)?;
    }
    let old = target.shared_snapshot(&chats, Read::Status)?;
    let rows = old.value["turns"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    assert_eq!(old.value["more"], true);
    assert!(!old.value.to_string().contains("private"));
    assert_eq!(rows[0]["turn"], 3);
    assert_eq!(rows[7]["turn"], 10);
    let version = rows[0]["version"].as_str().unwrap();
    let select = |turn| {
        target.shared_snapshot(
            &chats,
            Read::Message(Message {
                turn,
                answer: true,
                version,
                content_version: None,
                offset: 0,
            }),
        )
    };
    assert!(select(2).is_err());
    let selected = select(3)?;
    assert_eq!(selected.value["page"]["text"], "reply-private");
    target.confirm_snapshot(&chats, &selected)?;
    chats
        .db
        .execute(
            "UPDATE turns SET session=? WHERE number=3",
            [Uuid::new_v4().to_string()],
        )
        .map_err(db_err)?;
    assert!(select(3).is_err());
    assert!(target.confirm_snapshot(&chats, &selected).is_err());
    assert!(target.confirm_snapshot(&chats, &old).is_err());
    let last = target.shared_snapshot(&chats, Read::Summary)?;
    chats
        .db
        .execute("UPDATE turns SET state='interrupted' WHERE number=10", [])
        .map_err(db_err)?;
    assert!(target.confirm_snapshot(&chats, &last).is_err());
    assert!(target.confirm_snapshot(&chats, &empty).is_err());
    Ok(())
}

#[test]
fn same_length_replacement_cannot_continue_a_masked_message_or_return_to_page_one() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Codex)?;
    let id = chat.to_string();
    let target = Target::capture(&chats, chat)?;
    let cache = MessageCache::default();
    let prefix = format!("    {} TOKEN=", "x".repeat(4085));
    assert_eq!(prefix.len(), 4096);
    let source = |secret: &str| format!("{prefix}{secret}\n    let answer = 1;\n");
    let original = source("example-value");
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,state,created,finished,prompt,answer)
         VALUES(?1,?2,'completed',1,2,?3,?3)",
            params![id, Uuid::new_v4().to_string(), original],
        )
        .map_err(db_err)?;
    let status = target.shared_snapshot(&chats, Read::Status)?;
    let row = &status.value["turns"][0];
    assert!(row.get("contentVersion").is_none());
    let turn = row["turn"].as_u64().unwrap();
    let version = row["version"].as_str().unwrap();
    let request = |answer, content_version: Option<&str>, offset| {
        cache.snapshot(
            &target,
            &chats,
            Read::Message(Message {
                turn,
                answer,
                version,
                content_version,
                offset,
            }),
        )
    };
    assert!(request(true, None, 4096).is_err());
    let first = request(true, None, 0)?;
    target.confirm_snapshot(&chats, &first)?;
    cache.remember(&first);
    let token = first.value["contentVersion"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert_eq!(first.value["page"]["text"], prefix);
    assert_eq!(first.value["page"]["next"], 4096);
    let next = request(true, Some(token), 4096)?;
    assert_eq!(
        next.value["page"]["text"],
        "[removed]\n    let answer = 1;\n"
    );
    assert_eq!(request(true, Some(token), 0)?.value, first.value);
    assert!(request(false, Some(token), 0).is_err());
    let prompt = request(false, None, 0)?;
    let prompt_token = prompt.value["contentVersion"].as_str().unwrap();
    assert_ne!(token, prompt_token);
    assert_eq!(
        request(false, Some(prompt_token), 4096)?.value["page"],
        next.value["page"]
    );
    // The changed secret has identical length and the displayed bytes are
    // exactly the same. Only the original part's identity distinguishes it.
    let changed = source("another-value");
    assert_eq!(changed.len(), original.len());
    chats
        .db
        .execute(
            "UPDATE turns SET answer=? WHERE chat=?",
            params![changed, id],
        )
        .map_err(db_err)?;
    assert_eq!(
        target.shared_snapshot(&chats, Read::Status)?.value,
        status.value
    );
    assert!(target.confirm_snapshot(&chats, &first).is_err());
    assert!(target.confirm_snapshot(&chats, &next).is_err());
    assert!(request(true, Some(token), 4096).is_err());
    assert!(request(true, Some(token), 0).is_err());
    // The unrelated prompt remains readable.
    target.confirm_snapshot(&chats, &prompt)?;
    let new = request(true, None, 0)?;
    assert_ne!(new.value["contentVersion"], token);
    assert_eq!(new.value["page"], first.value["page"]);
    assert!(!new.value.to_string().contains("another-value"));
    Ok(())
}

#[test]
fn only_an_owner_stop_is_a_cancellation_in_the_list_and_turn_status() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Claude)?;
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,state,created,finished,prompt,error)
        VALUES(?,?,'interrupted',1,2,'request',?)",
            params![chat.to_string(), Uuid::new_v4().to_string(), OWNER_STOPPED],
        )
        .map_err(db_err)?;
    let target = Target::capture(&chats, chat)?;
    let stopped = target.shared_snapshot(&chats, Read::Status)?;
    let owner = target.shared_snapshot(&chats, Read::Summary)?;
    assert_eq!(stopped.value["latest"]["state"], "canceled");
    assert_eq!(stopped.value["turns"][0]["state"], "canceled");
    assert_eq!(owner.value["latest"], stopped.value["latest"]);
    assert!(!stopped.value.to_string().contains(OWNER_STOPPED));
    chats
        .db
        .execute(
            "UPDATE turns SET error='Unexpected exit' WHERE chat=?",
            [chat.to_string()],
        )
        .map_err(db_err)?;
    assert!(target.confirm_snapshot(&chats, &owner).is_err());
    let other = target.shared_snapshot(&chats, Read::Status)?;
    assert_eq!(other.value["latest"]["state"], "interrupted");
    assert_eq!(other.value["turns"][0]["state"], "interrupted");
    assert_ne!(
        other.value["turns"][0]["version"],
        stopped.value["turns"][0]["version"]
    );
    Ok(())
}

#[test]
fn reports_stay_on_the_last_visible_native_turn_and_never_open_earlier_context() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Claude)?;
    let key = chat.to_string();
    let target = Target::capture(&chats, chat)?;
    let session = Uuid::new_v4();
    chats
        .db
        .execute(
            "INSERT INTO turns(chat,session,state,created,prompt,answer)
         VALUES(?,?,'failed',1,'private','private')",
            params![key, session.to_string()],
        )
        .map_err(db_err)?;
    let number = chats.db.last_insert_rowid();
    let set = |reports: Value| {
        chats
            .db
            .execute(
                "INSERT OR REPLACE INTO chat_mcp_servers(chat,turn,servers) VALUES(?,?,?)",
                params![key, session.to_string(), reports.to_string()],
            )
            .map_err(db_err)
    };
    let read = || target.shared_snapshot(&chats, Read::Servers);
    set(json!(vec![json!({"status":"Connected"}); 257]))?;
    assert!(read().is_err());
    set(
        json!([{"status":"Connecting"},{"status":"Disabled"},{"status":"Failed","error":"private"},{"status":"unknown-private"}]),
    )?;
    let reported = read()?;
    let value = &reported.value;
    assert_eq!(value["reported"], true);
    assert_eq!(value["servers"][0]["status"], "pending");
    assert_eq!(value["servers"][1]["status"], "disabled");
    assert_eq!(value["servers"][2]["status"], "failed");
    assert_eq!(value["servers"][3]["status"], "unreported");
    assert!(!value.to_string().contains("private"));
    chats.db.execute_batch("CREATE TABLE IF NOT EXISTS chat_context_clears(request TEXT PRIMARY KEY,chat TEXT NOT NULL,version TEXT NOT NULL,after_turn INTEGER NOT NULL,UNIQUE(chat,after_turn));").map_err(db_err)?;
    chats.db.execute("INSERT INTO chat_context_clears(request,chat,version,after_turn) VALUES('clear',?,'value',?)",params![key,number]).map_err(db_err)?;
    assert!(target.confirm_snapshot(&chats, &reported).is_err());
    let reset = read()?.value;
    assert_eq!(reset["reported"], false);
    assert_eq!(reset["latest"], Value::Null);
    assert_eq!(reset["servers"], json!([]));
    assert_eq!(
        target.shared_snapshot(&chats, Read::Status)?.value["turns"],
        json!([])
    );
    Ok(())
}
