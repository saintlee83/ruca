//! Numeric usage reported by successful native provider turns. Counters
//! retain provider semantics, so cached and reasoning tokens are never
//! added to input or output totals a second time.
use super::{Chats, Connection, Provider, Uuid, db_err, invalid, now, params, rewind::COPIED};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path};

const MAX: u64 = 9_007_199_254_740_991;
const DAY: u64 = 86_400_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counters {
    input: u64,
    output: u64,
    cached: Option<u64>,
    written: Option<u64>,
    reasoning: Option<u64>,
}
pub(super) fn count(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n <= MAX)
}
impl Counters {
    fn parse(v: &Value) -> Option<Self> {
        Some(Self {
            input: count(&v["input_tokens"])?,
            output: count(&v["output_tokens"])?,
            cached: count(&v["cached_input_tokens"])
                .or_else(|| count(&v["cache_read_input_tokens"])),
            written: count(&v["cache_creation_input_tokens"]),
            reasoning: count(&v["reasoning_output_tokens"]),
        })
    }
    fn step(v: &Value) -> Option<Self> {
        Some(Self {
            input: count(&v["input"])?,
            output: count(&v["output"])?,
            cached: count(&v["cache"]["read"]),
            written: count(&v["cache"]["write"]),
            reasoning: count(&v["reasoning"]),
        })
    }
    fn add(self, other: Self) -> Option<Self> {
        let sum = |a: u64, b: u64| a.checked_add(b).filter(|v| *v <= MAX);
        let optional = |a: Option<u64>, b: Option<u64>| sum(a?, b?);
        Some(Self {
            input: sum(self.input, other.input)?,
            output: sum(self.output, other.output)?,
            cached: optional(self.cached, other.cached),
            written: optional(self.written, other.written),
            reasoning: optional(self.reasoning, other.reasoning),
        })
    }
}

#[derive(Default)]
pub(super) struct Capture {
    result: Option<Counters>,
    steps: BTreeMap<String, Counters>,
    incomplete: bool,
}
impl Capture {
    pub(super) fn observe(&mut self, provider: Provider, e: &Value) {
        match (provider, e["type"].as_str().unwrap_or("")) {
            (Provider::Codex, "turn.completed") => {
                self.result = Counters::parse(&e["usage"]);
            }
            // Claude ends once more for each message it reads after a reply, and counts anew.
            (Provider::Claude, "result") => {
                let part = Counters::parse(&e["usage"]);
                self.result = match (self.result, part) {
                    (Some(sum), Some(part)) => sum.add(part),
                    (sum, part) => part.or(sum),
                };
            }
            (Provider::Gemini, "result") => {
                self.result = Counters::parse(&e["stats"]);
            }
            (Provider::OpenCode, "step_finish") => {
                let part = &e["part"];
                if let (Some(id), Some(values)) = (
                    part["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 256),
                    Counters::step(&part["tokens"]),
                ) && (self.steps.len() < 4096 || self.steps.contains_key(id))
                {
                    self.steps.insert(id.to_owned(), values);
                } else {
                    self.incomplete = true;
                }
            }
            _ => {}
        }
    }
    fn finish(self) -> Option<Counters> {
        if self.incomplete {
            return None;
        }
        let mut parts = self.steps.into_values();
        let start = self.result.or_else(|| parts.next())?;
        parts.try_fold(start, Counters::add)
    }
    /// Best-effort bookkeeping must not turn a successful provider action
    /// into a retryable error. Missing measurements appear in the report.
    pub(super) fn save(self, db: &Connection, sid: Uuid) -> io::Result<()> {
        let Some(c) = self.finish() else {
            return Ok(());
        };
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_token_usage(
            session TEXT PRIMARY KEY, input INTEGER NOT NULL, output INTEGER NOT NULL,
            cached INTEGER, written INTEGER, reasoning INTEGER
        )",
        )
        .map_err(db_err)?;
        db.execute(
            "INSERT INTO chat_token_usage(session,input,output,cached,written,reasoning)
            VALUES(?,?,?,?,?,?) ON CONFLICT(session) DO NOTHING",
            params![
                sid.to_string(),
                c.input,
                c.output,
                c.cached,
                c.written,
                c.reasoning
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day_start_ms: Option<u64>,
    pub completed_turns: u64,
    pub measured_turns: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub from_ms: u64,
    pub through_ms: u64,
    pub daily: bool,
    pub buckets: Vec<Bucket>,
}
impl Chats {
    /// Return completed native turns started during a UTC calendar window.
    /// SQL never reads message bodies or provider identifiers.
    pub fn workspace_usage(
        &self,
        cwd: &Path,
        days: u16,
        through_ms: Option<u64>,
        daily: bool,
    ) -> io::Result<Report> {
        let through_ms = through_ms.unwrap_or_else(now);
        if !(1..=366).contains(&days) || through_ms > MAX {
            return Err(invalid(
                "Choose 1 to 366 days and a Unix millisecond timestamp",
            ));
        }
        let root = cwd.canonicalize()?;
        let from_ms = (through_ms / DAY).saturating_sub(u64::from(days) - 1) * DAY;
        let present:bool=self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='chat_token_usage')",[],|r|r.get(0)
        ).map_err(db_err)?;
        let usage = if present {
            "SELECT * FROM chat_token_usage"
        } else {
            "SELECT NULL AS session,NULL AS input,NULL AS output,NULL AS cached,NULL AS written,NULL AS reasoning WHERE 0"
        };
        // A chat goes on in a new thread once its context is cleared.
        let cleared = if self
            .db
            .table_exists(None, "chat_context_clears")
            .map_err(db_err)?
        {
            "(SELECT count(*) FROM chat_context_clears x WHERE x.chat=t.chat AND x.after_turn<t.number)"
        } else {
            "0"
        };
        let sql = format!(
            "WITH saved AS ({usage}),
            -- Codex reports what the whole thread has spent, so a turn is what that grew by.
            -- A smaller total is a count that began again.
            grown AS (SELECT s.session,s.input,s.output,s.cached,s.written,s.reasoning,
                lag(s.session) OVER thread AS before,lag(s.input) OVER thread AS input0,
                lag(s.output) OVER thread AS output0,lag(s.cached) OVER thread AS cached0,
                lag(s.reasoning) OVER thread AS reasoning0
              FROM saved s JOIN turns t ON t.session=s.session JOIN chats c ON c.id=t.chat
              WHERE c.cwd=?1 AND c.provider='codex' WINDOW thread AS (PARTITION BY t.chat,{cleared} ORDER BY t.number)),
            usage AS (
              SELECT s.* FROM saved s WHERE s.session NOT IN (SELECT session FROM grown WHERE before IS NOT NULL)
              UNION ALL
              SELECT session,iif(same,input-input0,input),iif(same,output-output0,output),
                iif(same,cached-cached0,cached),written,iif(same,reasoning-reasoning0,reasoning)
              FROM (SELECT *,input>=input0 AND output>=output0 AND coalesce(cached>=cached0,1)
                  AND coalesce(reasoning>=reasoning0,1) AS same FROM grown WHERE before IS NOT NULL))
            SELECT CASE WHEN c.provider='opencode2' THEN 'opencode' ELSE c.provider END,
              CASE WHEN ?4 THEN (t.created/{DAY})*{DAY} END,
              count(*),count(u.session),sum(u.input),sum(u.output),
              CASE WHEN count(u.cached)=count(u.session) THEN sum(u.cached) END,
              CASE WHEN count(u.written)=count(u.session) THEN sum(u.written) END,
              CASE WHEN count(u.reasoning)=count(u.session) THEN sum(u.reasoning) END
            FROM chats c JOIN (SELECT session,chat,created,state FROM turns t WHERE NOT {COPIED}
                UNION ALL SELECT session,chat,created,'completed' FROM chat_rewound_turns) t ON t.chat=c.id
              LEFT JOIN usage u ON u.session=t.session
            WHERE c.cwd=?1 AND t.created BETWEEN ?2 AND ?3 AND t.state='completed'
              AND NOT EXISTS(SELECT 1 FROM chat_imports i WHERE i.chat=c.id)
            GROUP BY 1,2 ORDER BY 2,1"
        );
        let mut stmt = self.db.prepare(&sql).map_err(db_err)?;
        let buckets = stmt
            .query_map(
                params![
                    serde_json::to_vec(root.as_os_str())?,
                    from_ms,
                    through_ms,
                    daily
                ],
                |row| {
                    let read = |n: usize| -> rusqlite::Result<Option<u64>> {
                        let result: Option<u64> = row.get(n)?;
                        if result.is_some_and(|v| v > MAX) {
                            return Err(rusqlite::Error::InvalidQuery);
                        }
                        Ok(result)
                    };
                    Ok(Bucket {
                        provider: row.get(0)?,
                        day_start_ms: row.get(1)?,
                        completed_turns: row.get(2)?,
                        measured_turns: row.get(3)?,
                        input_tokens: read(4)?,
                        output_tokens: read(5)?,
                        cached_input_tokens: read(6)?,
                        cache_write_tokens: read(7)?,
                        reasoning_tokens: read(8)?,
                    })
                },
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(Report {
            from_ms,
            through_ms,
            daily,
            buckets,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use serde_json::json;

    #[test]
    fn native_counters_are_provider_reported_and_repeated_steps_count_once() {
        let mut result = Capture::default();
        result.observe(Provider::Codex,&json!({"type":"turn.completed","usage":{"input_tokens":17,"cached_input_tokens":12,"output_tokens":5,"reasoning_output_tokens":3}}));
        let c = result.finish().unwrap();
        assert_eq!(
            (c.input, c.cached, c.output, c.reasoning),
            (17, Some(12), 5, Some(3))
        );
        let mut events = Capture::default();
        for (id, n) in [("one", 4), ("one", 4), ("two", 5)] {
            events.observe(Provider::OpenCode,&json!({"type":"step_finish","part":{"id":id,"tokens":{"input":n,"output":3,"cache":{"read":1}}}}));
        }
        let all = events.finish().unwrap();
        assert_eq!(
            (all.input, all.output, all.cached, all.reasoning),
            (9, 6, Some(2), None)
        );
        let mut incomplete = Capture::default();
        incomplete.observe(
            Provider::OpenCode,
            &json!({"type":"step_finish","part":{"id":"x"}}),
        );
        assert!(incomplete.finish().is_none());
        for v in [
            json!({"input_tokens":-1,"output_tokens":3}),
            json!({"input_tokens":1,"output_tokens":"4"}),
            json!({}),
        ] {
            let mut invalid = Capture::default();
            invalid.observe(Provider::Gemini, &json!({"type":"result","stats":v}));
            assert!(invalid.finish().is_none());
        }
    }

    #[test]
    fn a_claude_turn_with_two_results_counts_both() {
        let mut capture = Capture::default();
        for n in [1, 10] {
            let usage = json!({"input_tokens":n,"output_tokens":n * 2});
            capture.observe(Provider::Claude, &json!({"type":"result","usage":usage}));
        }
        let sum = capture.finish().unwrap();
        assert_eq!((sum.input, sum.output), (11, 22));
    }

    #[test]
    fn a_codex_turn_counts_what_its_thread_grew_by() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let chats = Store::at(&temp.path().join("profile"))?.chats()?;
        let root = temp.path().canonicalize()?;
        let run = |chat: Uuid, at: u64, usage: Value| -> io::Result<()> {
            let sid = Uuid::new_v4();
            let state = if usage.is_null() {
                "failed"
            } else {
                "completed"
            };
            chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,'',?)",
                    params![chat.to_string(), sid.to_string(), state, at],
                )
                .map_err(db_err)?;
            let mut capture = Capture::default();
            capture.observe(
                Provider::Codex,
                &json!({"type":"turn.completed","usage":usage}),
            );
            capture.save(&chats.db, sid)
        };
        let spent = |input: u64, cached: u64, output: u64| json!({"input_tokens":input,"cached_input_tokens":cached,"output_tokens":output});
        let report = |days| -> io::Result<_> {
            let all = chats.workspace_usage(&root, days, Some(DAY + 1), false)?;
            let all = &all.buckets[0];
            Ok((
                all.measured_turns,
                all.input_tokens,
                all.cached_input_tokens,
                all.output_tokens,
                all.reasoning_tokens,
            ))
        };
        let (one, two) = (
            chats.create(&root, Provider::Codex)?,
            chats.create(&root, Provider::Codex)?,
        );
        // The first turn lies before the shorter window, and the failed one is in the next total.
        run(one, DAY - 1, spent(100, 80, 10))?;
        run(two, DAY, spent(7, 0, 1))?;
        run(one, DAY, spent(250, 200, 25))?;
        run(one, DAY, Value::Null)?;
        run(one, DAY, spent(400, 300, 40))?;
        run(one, DAY, spent(30, 5, 2))?;
        assert_eq!(report(1)?, (4, Some(337), Some(225), Some(33), None));
        assert_eq!(report(2)?, (5, Some(437), Some(305), Some(43), None));

        // With its context cleared, the chat goes on in a new thread that can spend more.
        chats
            .db
            .execute_batch(&format!(
                "CREATE TABLE chat_context_clears(chat TEXT NOT NULL,after_turn INTEGER NOT NULL);
                 INSERT INTO chat_context_clears SELECT chat,max(number) FROM turns WHERE chat='{one}';"
            ))
            .map_err(db_err)?;
        run(one, DAY, spent(1000, 900, 100))?;
        run(one, DAY, spent(1100, 950, 110))?;
        assert_eq!(report(1)?, (6, Some(1437), Some(1175), Some(143), None));
        Ok(())
    }

    #[test]
    fn a_codex_count_that_was_not_known_before_stays_unknown() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let chats = Store::at(&temp.path().join("profile"))?.chats()?;
        let root = temp.path().canonicalize()?;
        let chat = chats.create(&root, Provider::Codex)?.to_string();
        for (at, reasoning) in [(DAY - 1, None), (DAY, Some(9)), (2 * DAY, Some(12))] {
            let sid = Uuid::new_v4();
            chats
                .db
                .execute(
                    "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'completed','',?)",
                    params![chat, sid.to_string(), at],
                )
                .map_err(db_err)?;
            let mut capture = Capture::default();
            capture.observe(
                Provider::Codex,
                &json!({"type":"turn.completed","usage":{
                "input_tokens":at,"output_tokens":at,"reasoning_output_tokens":reasoning}}),
            );
            capture.save(&chats.db, sid)?;
        }
        let days = chats.workspace_usage(&root, 3, Some(2 * DAY + 1), true)?;
        let days: Vec<_> = days
            .buckets
            .iter()
            .map(|day| day.reasoning_tokens)
            .collect();
        assert_eq!(days, [None, None, Some(3)]);
        Ok(())
    }

    #[test]
    fn aggregate_windows_exclude_other_workspaces_and_report_missing_measurements() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("root");
        let other = temp.path().join("other");
        std::fs::create_dir(&root)?;
        std::fs::create_dir(&other)?;
        let chats = Store::at(&temp.path().join("profile"))?.chats()?;
        let chat = chats.create(&root, Provider::Claude)?;
        let hidden = chats.create(&other, Provider::Claude)?;
        let turn = |id: Uuid, at: u64, state: &str| {
            let sid = Uuid::new_v4();
            chats.db.execute("INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,?,'PRIVATE_CONTENT',?)",
                params![id.to_string(),sid.to_string(),state,at]).unwrap();
            sid
        };
        turn(chat, DAY - 1, "completed");
        let first = chats.workspace_usage(&root, 2, Some(DAY + 1), false)?;
        assert_eq!(first.buckets[0].measured_turns, 0);
        assert_eq!(first.buckets[0].input_tokens, None);
        for sid in [
            turn(chat, DAY, "completed"),
            turn(hidden, DAY, "completed"),
            turn(chat, DAY, "failed"),
            turn(chat, DAY + 2, "completed"),
        ] {
            for n in [10, 999] {
                let mut capture = Capture::default();
                capture.observe(Provider::Claude,&json!({"type":"result","usage":{
                    "input_tokens":n,"output_tokens":4,"cache_read_input_tokens":20,"cache_creation_input_tokens":3
                }}));
                capture.save(&chats.db, sid)?;
            }
        }
        let day = chats.workspace_usage(&root, 1, Some(DAY + 1), true)?;
        let one = &day.buckets[0];
        assert_eq!(one.day_start_ms, Some(DAY));
        assert_eq!((one.completed_turns, one.measured_turns), (1, 1));
        assert_eq!(
            (
                one.input_tokens,
                one.output_tokens,
                one.cached_input_tokens,
                one.cache_write_tokens
            ),
            (Some(10), Some(4), Some(20), Some(3))
        );
        assert!(!serde_json::to_string(&day)?.contains("PRIVATE_CONTENT"));
        let all = chats.workspace_usage(&root, 2, Some(DAY + 1), false)?;
        assert_eq!(
            (
                all.buckets[0].completed_turns,
                all.buckets[0].measured_turns
            ),
            (2, 1)
        );
        assert_eq!(all.buckets[0].input_tokens, Some(10));
        assert_eq!(
            chats
                .workspace_usage(&root, 2, Some(DAY + 1), true)?
                .buckets
                .len(),
            2
        );
        assert!(chats.workspace_usage(&root, 367, None, true).is_err());
        Ok(())
    }
}
