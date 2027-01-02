//! Seed a completed question in a disposable test journal. Only production
//! code receiving a verified root app-server notification records real ones.
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        async_questions::{Card, Question},
        find::Target,
    },
};
use rusqlite::{Connection, params};
use std::io;

pub fn seed(
    chats: &Chats,
    db: &Connection,
    chat: Uuid,
    turn: u64,
    title: &str,
    options: &[&str],
) -> io::Result<Card> {
    let binding = Target::capture(chats, chat)?.async_question_scope(chats, turn)?;
    let questions = vec![Question {
        title: title.into(),
        options: options.iter().map(|s| s.to_string()).collect(),
    }];
    let tx = db.unchecked_transaction().map_err(io::Error::other)?;
    tx.execute(
        "UPDATE chat_async_questions SET state='retired',questions='[]'
                WHERE chat=? AND state!='retired'",
        [chat.to_string()],
    )
    .map_err(io::Error::other)?;
    let inserted=tx.execute("INSERT INTO chat_async_questions(chat,session,number,origin,binding,nonce,questions,state)
        SELECT chat,session,number,randomblob(32),?,?,?,'open' FROM turns WHERE chat=? AND number=?",
        params![binding.as_slice(),Uuid::new_v4().to_string(),serde_json::to_string(&questions)?,chat.to_string(),turn]
    ).map_err(io::Error::other)?;
    assert_eq!(inserted, 1);
    tx.commit().map_err(io::Error::other)?;
    chats
        .async_questions(chat)?
        .ok_or_else(|| io::Error::other("Missing test question"))
}
