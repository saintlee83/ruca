//! A bot asks in the turns its owner started by hand, and in no other.
use super::*;
use ruca_sessions::chat::{
    InterruptedTurn,
    bots::{Role, inbox::Filter},
    queued::Queued,
};

const WORKER: &str = env!("CARGO_BIN_EXE_ruca-session");

impl Chat {
    /// The Home Chat of a new bot in the same folder, and that bot.
    fn with_bot(&self) -> io::Result<(Uuid, Chat)> {
        let chats = self.chats()?;
        let role = Role {
            name: "Planner".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(&self.dir, Provider::Claude, role)?;
        let id = chats.open_bot_thread(bot, "home")?;
        let dir = self.dir.clone();
        Ok((bot, Chat { dir, id }))
    }

    /// Whether the turn under way could ask, once it is over. It gets its answers.
    fn asked(&self) -> io::Result<bool> {
        let turn = self.until(|chats| {
            for ask in chats.asks(self.id, None)? {
                chats.answer_ask(self.id, ask.item, &Answer::Once)?;
            }
            let turn = chats.history(self.id, None, 1)?.pop().unwrap();
            Ok((!["queued", "running"].contains(&&*turn.state)).then_some(turn))
        })?;
        assert_eq!(turn.state, "completed", "{turn:?}");
        Ok(turn.answer != "nobody to ask")
    }

    fn sql<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
        let db = rusqlite::Connection::open(self.dir.join("profile/sessions/chats.sqlite3"));
        db.unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

#[test]
fn its_owner_answers_and_steers_and_what_they_allowed_ends_with_the_turn() -> io::Result<()> {
    alone(
        "bots::its_owner_answers_and_steers_and_what_they_allowed_ends_with_the_turn",
        |f| {
            let (bot, home) = f.with_bot()?;
            home.send("tool")?;
            let ask = home.waiting()?;
            let chats = f.chats()?;
            let listed = || -> io::Result<_> {
                Ok(chats
                    .bot_activity(bot, Filter::All, None, 9)?
                    .entries
                    .remove(0))
            };
            assert_eq!(listed()?.asks.as_deref(), Some("Bash"));
            // The command line and paired devices are told what they were told before.
            assert!(serde_json::to_value(listed()?)?.get("asks").is_none());
            assert!(chats.review_bot_deletion(bot).is_err());
            // Pausing the bot stops what it starts, not what its owner is talking about.
            chats.pause_bot(bot, true)?;
            assert!(chats.answer_ask(home.id, ask.item, &Answer::Turn)?);
            assert_eq!(home.settled()?.answer, "done");
            assert_eq!(listed()?.asks, None);
            chats.pause_bot(bot, false)?;
            chats.send(home.id, "tool", Path::new(WORKER))?;
            assert!(!home.asked()?);

            home.send("steer-tool")?;
            home.steer("look here too")?;
            home.steer("and there")?;
            assert!(home.asked()?);
            // As written: the bot knows its role from the first message.
            let read = home.steered()?;
            let read: Vec<_> = read
                .iter()
                .map(|said| said["message"]["content"][0]["text"].as_str().unwrap())
                .collect();
            assert_eq!(read, ["look here too", "and there"]);
            let left =
                "SELECT count(*) FROM chat_by_hand WHERE id NOT IN (SELECT session FROM turns)";
            assert_eq!(home.sql::<u64>(left), 0);
            Ok(())
        },
    )
}

#[test]
fn who_wrote_a_message_decides_also_after_a_wait_or_a_cut() -> io::Result<()> {
    alone(
        "bots::who_wrote_a_message_decides_also_after_a_wait_or_a_cut",
        |f| {
            let (_, home) = f.with_bot()?;
            let (worker, chat) = (Path::new(WORKER), home.id);
            let (there, away) = (f.chats()?.attended(), f.chats()?);
            let sent = |item: &Queued| -> io::Result<bool> {
                there.queue_send(chat, item.id, item.revision, worker)?;
                home.asked()
            };
            assert!(sent(&there.queue_add(chat, "tool".into())?)?);
            assert!(!sent(&away.queue_add(chat, "tool".into())?)?);

            // Not read by the turn it was put into, it is the owner's still.
            home.send("steer-unread")?;
            home.steer("tool")?;
            home.settled()?;
            assert!(sent(&there.queue_list(chat)?[0])?);

            // As a crash or a stop leaves the last turn.
            let go_on = || -> io::Result<bool> {
                home.sql::<Option<String>>(
                    "UPDATE turns SET state='interrupted' WHERE number=(SELECT max(number) FROM turns) RETURNING NULL",
                );
                let turn = there.history(chat, None, 1)?.pop().unwrap();
                let thread = there.thread(chat)?.unwrap();
                let cut = InterruptedTurn::new(&there.info(chat)?, &turn, &thread).unwrap();
                there.continue_interrupted(&cut, worker)?.unwrap();
                home.asked()
            };
            // As a usage limit leaves it, once it is over.
            let after_limit = || -> io::Result<bool> {
                let db = home.dir.join("profile/sessions/chats.sqlite3");
                let db = rusqlite::Connection::open(db).unwrap();
                db.execute_batch(
                    "CREATE TABLE IF NOT EXISTS chat_usage_limits(session TEXT PRIMARY KEY,resets INTEGER,auto INTEGER NOT NULL DEFAULT 0);
                     INSERT INTO chat_usage_limits(session,resets) SELECT session,1 FROM turns ORDER BY number DESC LIMIT 1;
                     UPDATE turns SET state='failed' WHERE number=(SELECT max(number) FROM turns);",
                )
                .unwrap();
                let limit = there.usage_limit(chat)?.unwrap();
                there.continue_after_limit(&limit, worker)?.unwrap();
                home.asked()
            };
            assert!(go_on()? && go_on()? && after_limit()?);
            away.send(chat, "tool", worker)?;
            assert!(!home.asked()?);
            assert!(!go_on()? && !go_on()?);
            assert!(!after_limit()?);
            Ok(())
        },
    )
}
