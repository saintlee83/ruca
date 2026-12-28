//! Where the turns of a Codex chat are in Codex's session file, and the fork its next turn needs.
use super::{
    Before, Chats, Point, Provider, Uuid, cli_session::lines, db_err, gone, invalid, params,
};
use crate::chat::{Conversation, codex_rollout, codex_server, copilot, delegation};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use std::{
    io::{self, BufReader},
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
};

pub(in crate::chat) const TOO_OLD: &str = "To go back in a Codex chat, fork it or go on with a session of its own, Ruca needs Codex 0.180.0 or later. Update Codex, then try again.";

/// A turn as Codex names it. Ruca's turn is one of these, or more where Codex went on by itself.
struct Turn {
    id: String,
    /// When it began, in milliseconds.
    began: u64,
    said: Vec<String>,
    /// Codex was killed in one that has no end.
    ended: bool,
}

/// The turns of a thread. A fork can leave the earlier ones in the files of the one it came from,
/// which are only read if `forks` is set.
fn turns(home: &Path, thread: &str, forks: bool) -> io::Result<Vec<Turn>> {
    let mut turns: Vec<Turn> = Vec::new();
    let Some(whole) = codex_rollout::whole(home, thread, forks)? else {
        return Ok(turns);
    };
    lines(BufReader::new(whole), |line| {
        let text = String::from_utf8_lossy(line);
        let told = [
            "task_",
            "turn_aborted",
            "user_message",
            "UserMessage",
            "thread_rolled_back",
        ];
        let record: Value = if told.iter().any(|word| text.contains(word)) {
            serde_json::from_slice(line).unwrap_or_default()
        } else {
            Value::Null
        };
        if record["type"] != "event_msg" {
            return Ok(());
        }
        let told = &record["payload"];
        match told["type"].as_str() {
            Some("task_started") => turns.push(Turn {
                id: told["turn_id"].as_str().unwrap_or("").to_owned(),
                began: record["timestamp"]
                    .as_str()
                    .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                    .map_or(0, |at| at.as_millisecond() as u64),
                said: vec![],
                ended: false,
            }),
            Some("task_complete" | "turn_aborted") => {
                if let Some(turn) = turns.iter_mut().find(|turn| told["turn_id"] == turn.id) {
                    turn.ended = true;
                }
            }
            // One for each of the two ways Codex keeps a thread's history.
            Some("user_message") => {
                if let (Some(turn), Some(said)) = (turns.last_mut(), told["message"].as_str()) {
                    turn.said.push(said.to_owned());
                }
            }
            Some("item_completed") if told["item"]["type"] == "UserMessage" => {
                let parts = told["item"]["content"].as_array().into_iter().flatten();
                if let Some(turn) = turns.last_mut() {
                    turn.said
                        .extend(parts.filter_map(|part| Some(part["text"].as_str()?.to_owned())));
                }
            }
            // An earlier Codex took messages back in its own terminal so.
            Some("thread_rolled_back") => {
                for _ in 0..told["num_turns"].as_u64().unwrap_or(0) {
                    while turns.pop().is_some_and(|turn| turn.said.is_empty()) {}
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(turns)
}

/// Whether Codex was sent this message, with the chat's goal before it or not.
fn is_message(said: &str, prompt: &str) -> bool {
    said == prompt
        || said.starts_with("Conversation goal:\n")
            && said.ends_with(&format!("\n\nMessage:\n{prompt}"))
}

/// Unlike with Claude, a summary made since does no harm: a fork from before it has none.
pub(super) fn check_session(point: &Point) -> io::Result<()> {
    let turns = turns(&point.home, &point.thread, true)?;
    if turns.iter().any(|turn| turn.id == point.message) {
        Ok(())
    } else {
        Err(gone(Provider::Codex))
    }
}

/// What stands before the message that was sent at `sent` in the thread.
pub(super) fn before(home: &Path, thread: &str, sent: u64) -> io::Result<Before> {
    let turns = turns(home, thread, true)?;
    Ok(match turns.iter().rfind(|turn| turn.began < sent) {
        Some(last) if !last.id.is_empty() => Before::At(Point {
            thread: thread.to_owned(),
            message: last.id.clone(),
            home: home.to_owned(),
        }),
        None if !turns.is_empty() => Before::Start,
        _ => Before::Unknown,
    })
}

pub(super) fn check_version() -> io::Result<()> {
    let agent = delegation::Agent {
        exe: Provider::Codex.executable()?,
        handoff: false,
    };
    match copilot::ask_version(&mut agent.command())? {
        Some(version) if version >= codex_server::OLDEST => Ok(()),
        _ => Err(invalid(TOO_OLD)),
    }
}

impl Chats {
    /// Keeps the turn that Codex's session file told of last.
    pub(in crate::chat) fn codex_turn_reached(
        &self,
        turn: Uuid,
        thread: Option<&str>,
        rollout: &mut codex_rollout::Rollout,
    ) -> io::Result<()> {
        if let (Some(thread), Some((id, home))) = (thread, rollout.began()) {
            self.keep_end(turn, thread, &id, &home)?;
        }
        Ok(())
    }

    /// Finds out where Codex was before the turn, as far as that is not kept already: before a
    /// turn of an earlier Ruca, and after what the user did meanwhile in Codex's own terminal.
    /// Whatever is not certain is left out.
    pub(super) fn find_codex_end(&self, chat: Uuid, turn: u64) -> io::Result<()> {
        type Row = (String, u64, String, Option<String>, Option<String>);
        let rows = self
            .db
            .prepare(
                "SELECT t.session,t.created,t.prompt,e.thread,e.message FROM turns t
                 LEFT JOIN chat_turn_ends e ON e.session=t.session
                 WHERE t.chat=? AND t.number<=? ORDER BY t.number DESC LIMIT 2",
            )
            .and_then(|mut q| {
                q.query_map(params![chat.to_string(), turn], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<Result<Vec<Row>, _>>()
            })
            .map_err(db_err)?;
        let ([chosen, before], Some(home)) = (rows.as_slice(), self.codex_home(chat)) else {
            return Ok(());
        };
        let session = before.0.parse().map_err(io::Error::other)?;
        if let (Some(thread), Some(known)) = (&before.3, &before.4) {
            // A thread that was forked since can have turns that were taken back.
            if chosen.3.as_ref() == Some(thread) {
                let turns = turns(&home, thread, true)?;
                let since = turns.iter().skip_while(|turn| turn.id != *known);
                if let Some(last) = since.take_while(|turn| turn.began < chosen.1).last()
                    && !last.id.is_empty()
                    && last.id != *known
                {
                    self.keep_end(session, thread, &last.id, &home)?;
                }
            }
            return Ok(());
        }
        self.guess_codex_end(chat, &home, session, &before.2, before.1..chosen.1)
    }

    /// The same for where Codex ended the reply of a turn. What the user did in Codex's own
    /// terminal after it is no part of that.
    pub(super) fn find_codex_reply(&self, chat: Uuid, turn: u64) -> io::Result<()> {
        let unknown: Option<(String, u64, String, Option<u64>)> = self
            .db
            .query_row(
                "SELECT t.session,t.created,t.prompt,
                    (SELECT n.created FROM turns n WHERE n.chat=t.chat AND n.number>t.number
                     ORDER BY n.number LIMIT 1)
                 FROM turns t WHERE t.chat=? AND t.number=?
                    AND NOT EXISTS(SELECT 1 FROM chat_turn_ends e WHERE e.session=t.session)",
                params![chat.to_string(), turn],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_err)?;
        let (Some((session, began, prompt, next)), Some(home)) = (unknown, self.codex_home(chat))
        else {
            return Ok(());
        };
        let session = session.parse().map_err(io::Error::other)?;
        self.guess_codex_end(
            chat,
            &home,
            session,
            &prompt,
            began..next.unwrap_or(u64::MAX),
        )
    }

    /// Codex's turn that the reply ended with. `kept` can be a later one: a rewind of the message
    /// after the reply takes along what the user did in Codex's own terminal before that.
    pub(super) fn codex_reply_end(
        &self,
        chat: Uuid,
        turn: u64,
        kept: &Point,
    ) -> io::Result<String> {
        let (began, ended): (u64, Option<u64>) = self
            .db
            .query_row(
                "SELECT created,finished FROM turns WHERE chat=? AND number=?",
                params![chat.to_string(), turn],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)?;
        let ran = began..=ended.unwrap_or(u64::MAX);
        let mut turns = turns(&kept.home, &kept.thread, true)?;
        if let Some(at) = turns.iter().position(|turn| turn.id == kept.message) {
            turns.truncate(at + 1);
        }
        let own = turns.into_iter().rfind(|turn| ran.contains(&turn.began));
        Ok(own
            .map(|turn| turn.id)
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| kept.message.clone()))
    }

    /// Keeps the only one of Codex's turns that began `during` a turn of an earlier Ruca, if it
    /// has that turn's message.
    fn guess_codex_end(
        &self,
        chat: Uuid,
        home: &Path,
        session: Uuid,
        prompt: &str,
        during: Range<u64>,
    ) -> io::Result<()> {
        let threads = self
            .db
            .prepare(
                "SELECT thread FROM chats WHERE id=?1 AND thread IS NOT NULL
                 UNION SELECT thread FROM chat_rewinds WHERE chat=?1
                 UNION SELECT thread FROM chat_turn_ends
                    WHERE session IN (SELECT session FROM turns WHERE chat=?1)",
            )
            .and_then(|mut q| {
                q.query_map([chat.to_string()], |r| r.get(0))?
                    .collect::<Result<Vec<String>, _>>()
            })
            .map_err(db_err)?;
        let mut found = Vec::new();
        for thread in threads {
            let turns = turns(home, &thread, false)?.into_iter();
            found.extend(
                turns
                    .filter(|turn| during.contains(&turn.began))
                    .map(|turn| (thread.clone(), turn)),
            );
        }
        if let [(thread, turn)] = found.as_slice()
            && !turn.id.is_empty()
            && turn.said.iter().any(|said| is_message(said, prompt))
        {
            self.keep_end(session, thread, &turn.id, home)?;
        }
        Ok(())
    }

    /// Makes the fork that the chat waits for, and gives it to the chat. Its turn then goes on
    /// with it as with any thread.
    pub(in crate::chat) fn codex_fork(
        &self,
        chat: &Conversation,
        exec: &Command,
    ) -> io::Result<Option<String>> {
        let Some((thread, last)) = self.pending_fork(chat.id)? else {
            return Ok(None);
        };
        let home: PathBuf = self.codex_home(chat.id).unwrap_or_default();
        self.check_cli_session(chat.id, &thread, &last, &home)?;
        let turns = turns(&home, &thread, true)?;
        let at = turns.iter().position(|turn| turn.id == last);
        let at = at.ok_or_else(|| gone(Provider::Codex))?;
        let until = match turns.get(at + 1) {
            _ if turns[at].ended => json!({"lastTurnId":last}),
            // Codex takes a turn without an end for one that still runs.
            Some(next) => json!({"beforeTurnId":next.id}),
            None => json!({}),
        };
        let fork = codex_server::fork(self, chat, exec, &thread, until).map_err(|e| {
            invalid(&format!(
                "Codex could not fork its conversation for this chat, so nothing was sent. Send this message again to retry. Codex said: {e}"
            ))
        })?;
        // A turn that runs on elsewhere can have got more while Codex started.
        self.check_cli_session(chat.id, &thread, &last, &home)?;
        self.db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![fork, chat.id.to_string()],
            )
            .map_err(db_err)?;
        Ok(Some(fork))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_that_codex_took_back_are_not_in_a_session_file_of_an_earlier_version() -> io::Result<()>
    {
        let home = tempfile::tempdir()?;
        let thread = "01a2a74a-5a99-79c0-bb79-a4d0cd8359d6";
        let day = codex_rollout::days(home.path(), thread).remove(0);
        std::fs::create_dir_all(&day)?;
        let mut lines = vec![json!({"type":"session_meta","payload":{"id":thread}})];
        let mut tell = |payload: Value| {
            let at = "2026-12-24T09:03:17.890Z";
            lines.push(json!({"timestamp":at,"type":"event_msg","payload":payload}));
        };
        let started = |id: &str| json!({"type":"task_started","turn_id":id});
        for id in ["a", "b", "c"] {
            tell(started(id));
            tell(json!({"type":"user_message","message":format!("say {id} task_started")}));
            tell(json!({"type":"task_complete","turn_id":id}));
        }
        tell(started("compaction"));
        tell(json!({"type":"thread_rolled_back","num_turns":2}));
        tell(started("d"));
        let lines: Vec<_> = lines.iter().map(Value::to_string).collect();
        std::fs::write(
            day.join(format!("rollout-2026-12-24T18-03-17-{thread}.jsonl")),
            lines.join("\n"),
        )?;
        let found = turns(home.path(), thread, false)?;
        let found: Vec<_> = found
            .iter()
            .map(|turn| (&*turn.id, turn.said.len(), turn.ended))
            .collect();
        assert_eq!(found, [("a", 1, true), ("d", 0, false)]);
        assert_eq!(
            turns(home.path(), thread, false)?[0].began,
            1_798_102_997_890
        );
        Ok(())
    }

    #[test]
    fn a_message_is_told_from_one_that_only_ends_like_it() {
        assert!(is_message("go on", "go on"));
        let goal = "Conversation goal:\nShip\n\nMessage:\ngo on";
        assert!(is_message(goal, "go on"));
        assert!(!is_message(goal, "on"));
        assert!(!is_message("please go on", "go on"));
    }
}
