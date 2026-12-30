//! What was said in a session of Codex, from its own files.
use super::{PROMPT_LIMIT, Provider, RESULT_LIMIT, Said, Talk, add, lines, missing, time};
use crate::chat::{codex_rollout, steps::COMPACTED, wire};
use serde_json::Value;
use std::{
    io::{self, BufReader},
    path::Path,
};

/// The words of the records that count here. Most are long and say something else.
const TOLD: [&str; 10] = [
    "task_",
    "turn_aborted",
    "user_message",
    "agent_message",
    "UserMessage",
    "AgentMessage",
    "\"Plan\"",
    "\"plan\"",
    "ompact",
    "thread_rolled_back",
];

impl Talk {
    /// A turn that only summarizes is one the user asked for.
    fn name_compaction(&mut self) {
        if let Some(last) = self.turns.back_mut()
            && last.prompt.is_empty()
            && last.answer.is_empty()
            && !last.steps.is_empty()
            && last.steps.iter().all(|step| step.action == COMPACTED)
        {
            (last.prompt, last.command) = ("/compact".to_owned(), true);
        }
    }

    fn message(&mut self, text: &str, at: u64) {
        let text = Some(text).filter(|text| !text.trim().is_empty());
        let text = text.unwrap_or("[Image]");
        // Earlier versions kept messages without saying where a turn starts.
        let over = |turn: &Said| turn.ended || turn.end.is_empty() && !turn.answer.is_empty();
        if self.turns.back().is_none_or(over) {
            self.begin(Said {
                began: at,
                ..Said::default()
            });
        }
        let turn = self.turn(at);
        if turn.prompt.is_empty() && turn.answer.is_empty() {
            add(&mut turn.prompt, text, PROMPT_LIMIT);
        } else {
            self.steer(text, at);
        }
    }

    pub(super) fn codex(&mut self, record: &Value) {
        let last = self.turns.back().map_or(0, |turn| turn.until);
        let at = time(&record["timestamp"]).unwrap_or(last);
        let told = &record["payload"];
        let item = &told["item"];
        let words = |parts: &Value| {
            let parts = parts.as_array().into_iter().flatten();
            let texts = parts.filter_map(|part| part["text"].as_str());
            texts.collect::<Vec<_>>().join("\n")
        };
        match told["type"].as_str() {
            Some("task_started") => {
                self.name_compaction();
                self.begin(Said {
                    end: told["turn_id"].as_str().unwrap_or_default().to_owned(),
                    began: at,
                    until: at,
                    ..Said::default()
                });
            }
            Some(end @ ("task_complete" | "turn_aborted")) => {
                if let Some(turn) = self.turns.back_mut()
                    && told["turn_id"] == turn.end
                {
                    (turn.until, turn.ended) = (at, true);
                    turn.over = end == "task_complete";
                }
            }
            // One for each of the two ways Codex keeps a thread's history.
            Some("user_message") => {
                self.message(told["message"].as_str().unwrap_or_default(), at);
            }
            Some("agent_message") => {
                let text = told["message"].as_str().unwrap_or_default();
                add(&mut self.turn(at).answer, text, RESULT_LIMIT);
            }
            Some("context_compacted") => self.compacted("", at),
            Some("item_completed") => match item["type"].as_str() {
                Some("UserMessage" | "user_message") => self.message(&words(&item["content"]), at),
                Some("AgentMessage" | "agent_message") => {
                    add(
                        &mut self.turn(at).answer,
                        &words(&item["content"]),
                        RESULT_LIMIT,
                    );
                }
                // What Codex took out of its message in Plan mode, in both ways.
                Some("Plan" | "plan") => {
                    let plan = item["text"].as_str().unwrap_or_default();
                    add(&mut self.turn(at).answer, plan, RESULT_LIMIT);
                }
                Some("ContextCompaction") => self.compacted("", at),
                _ => {}
            },
            // An earlier Codex took messages back in its own terminal so.
            Some("thread_rolled_back") => {
                self.name_compaction();
                self.settle();
                for _ in 0..told["num_turns"].as_u64().unwrap_or(0) {
                    while self.turns.pop_back().is_some_and(|turn| turn.command) {}
                }
            }
            _ => {}
        }
    }
}

pub(super) fn read(home: &Path, thread: &str) -> io::Result<Talk> {
    let whole = codex_rollout::whole(home, thread, true)?;
    let whole = whole.ok_or_else(|| missing(Provider::Codex))?;
    let mut talk = Talk::default();
    talk.unshown.earlier = whole.begins_before;
    let mut size = 0;
    lines(BufReader::new(whole), |line| {
        size += 1;
        let text = String::from_utf8_lossy(line);
        if !TOLD.iter().any(|told| text.contains(told)) {
            return Ok(());
        }
        // Codex passes over a line it cannot read too.
        if let Ok(record) = wire::parse(line)
            && record["type"] == "event_msg"
        {
            talk.codex(&record);
        }
        Ok(())
    })?;
    talk.name_compaction();
    talk.settle();
    talk.size = talk.turns.back().filter(|last| !last.ended).map(|_| size);
    Ok(talk)
}
