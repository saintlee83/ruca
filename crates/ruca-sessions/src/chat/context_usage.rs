//! How full a conversation's context window is, as Orca's composer ring reads it. The newest
//! response of the main thread says what the model read; the totals of a turn count that
//! context once for each model call, so they are never used here.
//!
//! Only Claude's stream gives both numbers. Codex and Gemini end a turn with totals, and
//! OpenCode gives each step's tokens, but none of them names the window's size.
use super::{Chats, Connection, Provider, Uuid, codex::has_table, db_err, params, usage::count};
use rusqlite::OptionalExtension;
use serde_json::Value;
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUsage {
    pub used: u64,
    pub window: u64,
}

/// Follows one turn's stream and keeps the conversation's newest reading.
pub(super) struct Tracker<'a> {
    db: &'a Connection,
    chat: String,
    /// The model the session started with, which alone names a long window (`[1m]`).
    init: Option<String>,
    /// The newest reading, and the model that gave it.
    last: Option<(u64, String)>,
}

impl<'a> Tracker<'a> {
    pub(super) fn new(db: &'a Connection, chat: Uuid) -> Self {
        Self {
            db,
            chat: chat.to_string(),
            init: None,
            last: None,
        }
    }

    /// Best effort: a reading that cannot be kept must not fail the turn.
    pub(super) fn observe(&mut self, provider: Provider, e: &Value) {
        // A subagent fills a window of its own.
        if provider != Provider::Claude || e["parent_tool_use_id"].is_string() {
            return;
        }
        let _ = match (e["type"].as_str(), e["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                self.init = e["model"].as_str().map(str::to_owned);
                Ok(())
            }
            (Some("system"), Some("compact_boundary")) | (Some("conversation_reset"), _) => {
                self.last = None;
                forget(self.db, &self.chat)
            }
            (Some("assistant"), _) => self.response(&e["message"]),
            (Some("result"), _) => self.result(&e["modelUsage"]),
            _ => Ok(()),
        };
    }

    fn write(&self, sql: &str, values: impl rusqlite::Params) -> io::Result<()> {
        self.db
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS chat_context_usage(
                chat TEXT PRIMARY KEY, used INTEGER, window INTEGER, model TEXT, picked TEXT)",
            )
            .map_err(db_err)?;
        self.db.execute(sql, values).map_err(db_err)?;
        Ok(())
    }

    fn response(&mut self, message: &Value) -> io::Result<()> {
        let (Some(used), Some(model)) = (used(&message["usage"]), message["model"].as_str()) else {
            return Ok(());
        };
        let reading = Some((used, model.to_owned()));
        // Each block of a response arrives as a message with the same usage.
        if self.last == reading {
            return Ok(());
        }
        self.last = reading;
        // The window kept is the one of the model that answered before.
        self.write(
            "INSERT INTO chat_context_usage(chat,used,model,picked)
             VALUES(?1,?2,?3,(SELECT o.model FROM chat_options o WHERE o.chat=?1))
             ON CONFLICT(chat) DO UPDATE SET used=excluded.used,
               window=CASE WHEN model IS excluded.model AND picked IS excluded.picked THEN window END,
               model=excluded.model,picked=excluded.picked",
            params![self.chat, used, model],
        )
    }

    fn result(&self, models: &Value) -> io::Result<()> {
        let Some((_, model)) = &self.last else {
            return Ok(());
        };
        let Some(window) = window(models, self.init.as_deref(), model) else {
            return Ok(());
        };
        self.write(
            "UPDATE chat_context_usage SET window=? WHERE chat=?",
            params![window, self.chat],
        )
    }
}

/// What was measured is gone; the next response measures what is left.
pub(super) fn forget(db: &Connection, chat: &str) -> io::Result<()> {
    if has_table(db, "chat_context_usage")? {
        db.execute(
            "UPDATE chat_context_usage SET used=NULL WHERE chat=?",
            [chat],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

/// Everything the model read for one response. A response Claude Code wrote itself has zeros.
fn used(usage: &Value) -> Option<u64> {
    let cache = |name: &str| match &usage[name] {
        Value::Null => Some(0),
        value => count(value),
    };
    count(&usage["input_tokens"])?
        .checked_add(cache("cache_creation_input_tokens")?)?
        .checked_add(cache("cache_read_input_tokens")?)
        .filter(|used| *used > 0)
}

/// The window of the model that answered. A result also lists the models of subagents and side
/// calls, so when the names leave more than one size there is no answer.
fn window(models: &Value, init: Option<&str>, answered: &str) -> Option<u64> {
    let base = |name: &str| {
        let name = name.split('[').next().unwrap_or(name);
        name.trim().to_lowercase()
    };
    let models = models.as_object()?;
    let named: Vec<_> = models
        .iter()
        .filter(|(name, usage)| {
            [Some(name.as_str()), usage["canonicalModel"].as_str()]
                .into_iter()
                .flatten()
                .any(|name| base(name) == base(answered))
        })
        .collect();
    let exact = named.iter().find(|(name, _)| Some(name.as_str()) == init);
    let pool: Vec<_> = match exact {
        Some((_, usage)) => vec![*usage],
        None if named.is_empty() => models.values().collect(),
        None => named.iter().map(|(_, usage)| *usage).collect(),
    };
    let sizes: Vec<_> = pool
        .iter()
        .map(|usage| count(&usage["contextWindow"]))
        .collect();
    sizes
        .first()
        .copied()
        .flatten()
        .filter(|size| *size > 0 && sizes.iter().all(|other| *other == Some(*size)))
}

impl Chats {
    /// None until a response and its model's window are both known, and again after a
    /// compaction or the choice of another model until the next response.
    pub fn context_usage(&self, chat: Uuid) -> io::Result<Option<ContextUsage>> {
        if !has_table(&self.db, "chat_context_usage")? {
            return Ok(None);
        }
        self.db
            .query_row(
                "SELECT used,window FROM chat_context_usage WHERE chat=?1 AND used>0 AND window>0
                 AND picked IS (SELECT o.model FROM chat_options o WHERE o.chat=?1)",
                [chat.to_string()],
                |r| {
                    Ok(ContextUsage {
                        used: r.get(0)?,
                        window: r.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use serde_json::json;

    const MODEL: &str = "claude-opus-5-5";

    fn response(model: &str, usage: Value) -> Value {
        json!({"type":"assistant","parent_tool_use_id":null,
            "message":{"role":"assistant","model":model,"usage":usage}})
    }
    fn read(model: &str, fresh: u64, written: u64, cached: u64) -> Value {
        response(
            model,
            json!({"input_tokens":fresh,"cache_creation_input_tokens":written,
                "cache_read_input_tokens":cached,"output_tokens":16}),
        )
    }
    fn result(models: Value) -> Value {
        json!({"type":"result","subtype":"success","is_error":false,"modelUsage":models,
            "usage":{"input_tokens":6,"cache_creation_input_tokens":22365,
                "cache_read_input_tokens":28272,"output_tokens":173}})
    }
    fn init(model: &str) -> Value {
        json!({"type":"system","subtype":"init","model":model})
    }
    fn reading(used: u64, window: u64) -> Option<ContextUsage> {
        Some(ContextUsage { used, window })
    }

    struct Fixture {
        root: tempfile::TempDir,
        chats: Chats,
        chat: Uuid,
    }
    fn fixture() -> io::Result<Fixture> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let chat = chats.create(root.path(), Provider::Claude)?;
        Ok(Fixture { root, chats, chat })
    }
    impl Fixture {
        fn turn(&self, events: &[Value]) -> io::Result<Option<ContextUsage>> {
            self.play(Provider::Claude, events)
        }
        fn play(&self, provider: Provider, events: &[Value]) -> io::Result<Option<ContextUsage>> {
            let mut tracker = Tracker::new(&self.chats.db, self.chat);
            events.iter().for_each(|e| tracker.observe(provider, e));
            self.chats.context_usage(self.chat)
        }
    }

    #[test]
    fn the_last_response_counts_and_the_turns_totals_and_subagents_do_not() -> io::Result<()> {
        let f = fixture()?;
        assert_eq!(f.chats.context_usage(f.chat)?, None);
        // Three model calls, as Claude Code 2.1 streams them.
        let calls = [
            init("claude-opus-5-5[1m]"),
            read(MODEL, 2, 5244, 11514),
            read(MODEL, 2, 121, 16758),
            read(MODEL, 2, 17000, 0),
        ];
        // The first turn does not know the window yet.
        assert_eq!(f.turn(&calls)?, None);
        let mut subagent = read("claude-haiku-4-5", 90000, 0, 0);
        subagent["parent_tool_use_id"] = "toolu_1".into();
        let mut turn = calls.to_vec();
        turn.push(subagent);
        turn.push(result(json!({
            "claude-haiku-4-5-20251001":{"contextWindow":200000},
            "claude-opus-5-5[1m]":{"contextWindow":1000000,"canonicalModel":MODEL}
        })));
        assert_eq!(f.turn(&turn)?, reading(17002, 1_000_000));
        // The next turn moves the reading while it runs.
        assert_eq!(
            f.turn(&[read(MODEL, 3, 0, 17051)])?,
            reading(17054, 1_000_000)
        );
        // Another chat has none, and the reading outlives the store.
        let other = f.chats.create(f.root.path(), Provider::Claude)?;
        assert_eq!(f.chats.context_usage(other)?, None);
        let reopened = Store::at(&f.root.path().join("profile"))?.chats()?;
        assert_eq!(reopened.context_usage(f.chat)?, reading(17054, 1_000_000));
        Ok(())
    }

    #[test]
    fn a_compaction_or_another_model_drops_the_reading_until_it_is_measured_again() -> io::Result<()>
    {
        let f = fixture()?;
        let sized = result(json!({MODEL:{"contextWindow":200000}}));
        let full = [read(MODEL, 1, 0, 180000), sized.clone()];
        assert_eq!(f.turn(&full)?, reading(180001, 200_000));
        let boundary = json!({"type":"system","subtype":"compact_boundary",
            "compact_metadata":{"trigger":"auto","pre_tokens":180001,"post_tokens":1011}});
        assert_eq!(f.turn(std::slice::from_ref(&boundary))?, None);
        // The turn's totals after it still say nothing.
        assert_eq!(f.turn(&[boundary.clone(), sized.clone()])?, None);
        let after = [boundary, read(MODEL, 1, 9000, 0)];
        assert_eq!(f.turn(&after)?, reading(9001, 200_000));
        assert_eq!(f.turn(&[json!({"type":"conversation_reset"})])?, None);

        f.turn(&full)?;
        let (chat, id) = (f.chat.to_string(), Uuid::new_v4().to_string());
        f.chats
            .db
            .execute("UPDATE chats SET thread=? WHERE id=?", [&id, &chat])
            .map_err(db_err)?;
        f.chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','',1)",
                [&chat, &id],
            )
            .map_err(db_err)?;
        let version = f.chats.chat_context(f.chat)?.version.unwrap();
        f.chats
            .clear_chat_context(f.chat, &version, Uuid::new_v4())?;
        assert_eq!(f.chats.context_usage(f.chat)?, None);

        f.turn(&full)?;
        f.chats.options(f.chat, Some(Some("haiku".into())), None)?;
        assert_eq!(f.chats.context_usage(f.chat)?, None);
        // Its first response is not measured against the window of the model before it.
        let haiku = read("claude-haiku-4-5", 5, 0, 0);
        assert_eq!(f.turn(std::slice::from_ref(&haiku))?, None);
        let sized = result(json!({"claude-haiku-4-5":{"contextWindow":100000}}));
        assert_eq!(f.turn(&[haiku, sized])?, reading(5, 100_000));
        // A model changed by the agent itself does the same.
        assert_eq!(f.turn(&[read(MODEL, 7, 0, 0)])?, None);
        Ok(())
    }

    #[test]
    fn missing_or_invalid_numbers_change_nothing() -> io::Result<()> {
        let f = fixture()?;
        let sized = result(json!({MODEL:{"contextWindow":200000}}));
        // Only the input is required.
        let plain = response(MODEL, json!({"input_tokens":40,"output_tokens":1}));
        assert_eq!(f.turn(&[plain, sized])?, reading(40, 200_000));
        for usage in [
            json!(null),
            json!({}),
            json!({"input_tokens":0,"output_tokens":0}),
            json!({"input_tokens":-4}),
            json!({"input_tokens":"9"}),
            json!({"input_tokens":9,"cache_read_input_tokens":-1}),
            json!({"input_tokens":9,"cache_read_input_tokens":u64::MAX}),
        ] {
            let broken = response(MODEL, usage);
            assert_eq!(f.turn(&[broken])?, reading(40, 200_000));
        }
        for size in [json!(null), json!(0), json!(-1), json!("200000")] {
            let models = json!({MODEL:{"contextWindow":size},"other":{"contextWindow":5}});
            assert_eq!(window(&models, None, MODEL), None);
        }
        assert_eq!(window(&json!(null), None, MODEL), None);
        // Two sizes of the same model are told apart only by the one it started with.
        let long = format!("{MODEL}[1m]");
        let two = json!({MODEL:{"contextWindow":200000},long.clone():{"contextWindow":1000000}});
        assert_eq!(window(&two, None, MODEL), None);
        assert_eq!(window(&two, Some(&long), MODEL), Some(1_000_000));
        // A gateway's own name for the only model still gives its size.
        let gateway = json!({"us.anthropic.opus":{"contextWindow":200000}});
        assert_eq!(window(&gateway, None, MODEL), Some(200_000));
        Ok(())
    }

    #[test]
    fn providers_that_give_no_window_have_no_reading() -> io::Result<()> {
        let f = fixture()?;
        for (provider, event) in [
            (
                Provider::Codex,
                json!({"type":"turn.completed","usage":{"input_tokens":24763,
                    "cached_input_tokens":24448,"output_tokens":122,"reasoning_output_tokens":0}}),
            ),
            (
                Provider::Gemini,
                json!({"type":"result","status":"success","stats":{"total_tokens":120,
                    "input_tokens":100,"output_tokens":20,"cached":0}}),
            ),
            (
                Provider::OpenCode,
                json!({"type":"step_finish","part":{"id":"prt_1","tokens":{"input":671,
                    "output":8,"reasoning":0,"cache":{"read":21415,"write":0}}}}),
            ),
        ] {
            assert_eq!(f.play(provider, &[event])?, None);
        }
        assert!(!has_table(&f.chats.db, "chat_context_usage")?);
        Ok(())
    }
}
