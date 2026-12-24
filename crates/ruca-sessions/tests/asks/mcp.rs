//! What an MCP server asks for through Claude.
use super::*;
use ruca_sessions::chat::asks::form::Entry;

fn next(f: &Chat, last: Uuid) -> io::Result<Ask> {
    f.until(|chats| {
        let next = chats.asks(f.id, None)?.pop();
        Ok(next.filter(|next| next.item != last))
    })
}

fn done(f: &Chat, item: Uuid) -> io::Result<()> {
    f.until(|chats| {
        let ask = chats.asks(f.id, None)?.pop().filter(|ask| ask.item == item);
        let done =
            matches!(ask.and_then(|ask| ask.waiting), Some(Wants::Page(page)) if page.completed);
        Ok(done.then_some(()))
    })
}

#[test]
fn a_form_and_pages_are_answered_as_claude_expects() -> io::Result<()> {
    alone(
        "mcp::a_form_and_pages_are_answered_as_claude_expects",
        |f| {
            // Full access allows tools, but this is the user's to answer.
            f.chats()?.set_permission(f.id, Some("full-access"))?;
            f.send("mcp")?;
            let ask = f.waiting()?;
            let Some(Wants::Form(form)) = &ask.waiting else {
                panic!("{ask:?}")
            };
            assert_eq!((&*form.server, &*form.message), ("docs", "Name?"));
            let filled = |text: &str| Answer::Filled(vec![Entry::Typed(text.into())]);
            assert!(
                f.chats()?
                    .answer_ask(f.id, ask.item, &filled("zq"))
                    .is_err()
            );
            answer(f, ask.item, filled("quince-7731"))?;

            // The first page is opened, and its server says later that it is done.
            let page = next(f, ask.item)?;
            assert!(matches!(&page.waiting, Some(Wants::Page(page)) if page.host == "a.example"));
            answer(f, page.item, Answer::Once)?;
            // The second is done while its card waits, and it still waits for the user.
            let page = next(f, page.item)?;
            done(f, page.item)?;
            assert_eq!(f.replies()?.len(), 2);
            answer(f, page.item, Answer::Once)?;
            let page = next(f, page.item)?;
            answer(f, page.item, Answer::Dismiss)?;

            assert_eq!(f.settled()?.state, "completed");
            let replies: Vec<_> = f.replies()?.iter().map(|r| r["response"].clone()).collect();
            assert_eq!(
                replies,
                [
                    json!({"action":"accept","content":{"name":"quince-7731"}}),
                    json!({"action":"accept"}),
                    json!({"action":"accept"}),
                    json!({"action":"cancel"}),
                ]
            );
            assert_eq!(
                f.said()?,
                [
                    "You answered the form of the MCP server docs",
                    "You opened a.example for the MCP server docs · The server says it is done",
                    "You went on with the MCP server docs, which was done with a.example",
                    "You dismissed what the MCP server docs asked for",
                ]
            );
            let db =
                rusqlite::Connection::open(f.dir.join("profile/sessions/chats.sqlite3")).unwrap();
            let sql =
                "SELECT count(*) FROM chat_asks WHERE answer IS NOT NULL OR request IS NOT NULL";
            assert_eq!(db.query_row(sql, [], |r| r.get::<_, u64>(0)).unwrap(), 0);
            Ok(())
        },
    )
}

#[test]
fn what_cannot_be_shown_is_declined_and_what_is_taken_back_goes_away() -> io::Result<()> {
    alone(
        "mcp::what_cannot_be_shown_is_declined_and_what_is_taken_back_goes_away",
        |f| {
            f.send("mcp-refused")?;
            assert_eq!(f.settled()?.state, "completed");
            for reply in f.replies()? {
                assert_eq!(reply["subtype"], "success");
                assert_eq!(reply["response"], json!({"action":"decline"}));
            }
            assert_eq!(f.replies()?.len(), 2);
            let said = f.said()?;
            assert_eq!(said.len(), 2);
            assert!(
                said.iter()
                    .all(|s| s.starts_with("Ruca refused a request from Claude: "))
            );
            assert!(said[0].contains("https"));

            f.send("mcp-withdrawn")?;
            let ask = f.waiting()?;
            fs::write(f.dir.join("withdraw"), "")?;
            // The turn still runs.
            f.until(|chats| Ok(chats.asks(f.id, None)?.is_empty().then_some(())))?;
            assert!(!f.chats()?.answer_ask(f.id, ask.item, &Answer::Dismiss)?);
            fs::write(f.dir.join("gone"), "")?;
            assert_eq!(f.settled()?.state, "completed");
            assert_eq!(f.replies()?.len(), 2);
            assert_eq!(
                f.said()?[2],
                "Ended without an answer: a request from the MCP server docs"
            );
            Ok(())
        },
    )
}
