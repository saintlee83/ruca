//! Orca's Resume in New Chat: a chat that goes on with a session of Claude's or Codex's own, such
//! as one from a terminal.
//!
//! It is made as a fork of a chat is, with what was said in the session so far, and its first
//! message forks the session there. So the session can stay open in its terminal, another window or
//! the agent's own app, and none of its files is ever written to. Making the chat starts no agent.
use super::{Chats, Provider, Uuid, codex as threads, db_err, inbox, invalid, params};
use crate::chat::{
    PROMPT_LIMIT, RESULT_LIMIT,
    codex_server::FRAME_LIMIT,
    now, options, plans,
    steps::{self, Steer, Step},
    titles,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::{self, BufRead, Read},
    path::Path,
};

pub(super) mod claude;
mod codex;
mod follow;
pub use follow::CliTurns;

/// `chat_cli_sessions`: the session `source` a chat was made from, the place in it where the chat
/// goes on, how many records it had if its last turn was not over, whether it has turns before
/// those of the chat, and whether it was summarized there. `chat_forks` has which turns came
/// along. A fork of that chat at that place has the same, with the chat as the source there.
pub(super) const TABLE: &str = "CREATE TABLE IF NOT EXISTS chat_cli_sessions(
        chat TEXT PRIMARY KEY,source TEXT NOT NULL,message TEXT NOT NULL,size INTEGER,
        earlier INTEGER NOT NULL,summarized INTEGER NOT NULL);";

/// The most a chat takes along of a session: the newest of it.
const MOST_TURNS: usize = 2000;
const MOST_TEXT: usize = 16 * 1024 * 1024;
/// Nobody sends as many messages into one turn. Only a made-up file has more.
const MOST_STEPS: usize = 2000;

/// Nobody has written in chat `c` of `s` and `f`, nor can an undo bring back what somebody did.
const UNUSED: &str = "c.thread IS NULL
    AND NOT EXISTS(SELECT 1 FROM chat_prompts q WHERE q.chat=c.id)
    AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.chat=c.id AND t.number>f.through)
    AND NOT EXISTS(SELECT 1 FROM chat_rewind_undos u WHERE u.of_chat=c.id)";

/// A session as Ruca finds it among an agent's own files.
pub struct CliSession<'a> {
    pub agent: Provider,
    /// The agent's own ID for it.
    pub id: &'a str,
    /// The folder the agent keeps its sessions in, and the file of this one.
    pub home: &'a Path,
    pub log: &'a Path,
    /// The folder the session works in.
    pub cwd: &'a Path,
    pub title: &'a str,
}

/// What a chat does not show of the session it goes on with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unshown {
    /// The session has messages before the first one in the chat.
    pub earlier: bool,
    /// The agent has summarized the conversation, and knows what was before only so. Of a session
    /// that is read, whether it did before the first turn that is shown.
    pub summarized: bool,
}

/// How a turn stands, by what the agent wrote down of it.
#[derive(Debug, Default, PartialEq)]
enum Stop {
    /// Nothing says that it is over.
    #[default]
    Open,
    Done,
    /// By the user.
    Interrupted,
    Failed(String),
}

/// A turn of the session as the chat shows it.
#[derive(Debug, Default)]
struct Said {
    prompt: String,
    /// The prompt is a command that the agent's program can carry out by itself.
    command: bool,
    answer: String,
    steps: Vec<Step>,
    began: u64,
    until: u64,
    /// The place in the session where it ends.
    end: String,
    /// Nothing can be added to a turn of Codex's that ended.
    ended: bool,
    /// The agent said all it had to say.
    over: bool,
    /// Only what is followed while the agent works looks at it, and Codex's is not.
    stop: Stop,
}

/// What was said in a session, and how it stands.
#[derive(Debug, Default)]
struct Talk {
    turns: VecDeque<Said>,
    unshown: Unshown,
    plan: bool,
    /// How many records it has, if the last turn is not over and can still change.
    size: Option<u64>,
    /// The turns that began, and those left out at the start.
    begun: u64,
    gone: u64,
}

/// Adds to what was said, up to a limit.
fn add(said: &mut String, more: &str, most: usize) {
    let more = more.trim_matches('\n');
    if more.trim().is_empty() {
        return;
    }
    if !said.is_empty() {
        said.push_str("\n\n");
    }
    said.push_str(more);
    if said.len() > most {
        said.truncate(said.floor_char_boundary(most));
        said.push('…');
    }
}

impl Talk {
    /// The turn that runs, or one without a prompt where the session starts in the middle of it.
    fn turn(&mut self, at: u64) -> &mut Said {
        if self.turns.is_empty() {
            self.begin(Said {
                began: at,
                ..Said::default()
            });
        }
        let turn = self.turns.back_mut().unwrap();
        turn.until = turn.until.max(at);
        turn
    }

    fn begin(&mut self, turn: Said) {
        self.settle();
        self.turns.push_back(turn);
        self.begun += 1;
        let size = |turn: &Said| {
            let steps: usize = turn.steps.iter().map(|step| step.target.len()).sum();
            turn.prompt.len() + turn.answer.len() + steps
        };
        let mut text: usize = self.turns.iter().map(size).sum();
        while self.turns.len() > MOST_TURNS || (text > MOST_TEXT && self.turns.len() > 1) {
            let Some(gone) = self.turns.pop_front() else {
                break;
            };
            text -= size(&gone);
            self.gone += 1;
            self.unshown.earlier = true;
            self.unshown.summarized |= gone.steps.iter().any(|s| s.action == steps::COMPACTED);
        }
    }

    fn step(&mut self, step: Step, at: u64) {
        let turn = self.turn(at);
        if turn.steps.len() < MOST_STEPS {
            turn.steps.push(step);
        }
    }

    /// A message the user sent while the agent worked.
    fn steer(&mut self, message: &str, at: u64) {
        let after = self.turn(at).answer.len();
        let mut target = String::new();
        add(&mut target, message, PROMPT_LIMIT);
        let step = Step {
            action: steps::STEERED.to_owned(),
            target,
            started_ms: Some(at),
            ended_ms: Some(at),
            steer: Some(Steer {
                images: vec![],
                after,
            }),
            ..Step::default()
        };
        self.step(step, at);
    }

    fn compacted(&mut self, sizes: &str, at: u64) {
        self.step(steps::step(steps::COMPACTED, sizes), at);
    }

    /// Ends the last turn. One that nobody asked for goes on with the turn before it, and of one
    /// in which nothing was said only its end counts.
    fn settle(&mut self) {
        let Some(last) = self.turns.pop_back() else {
            return;
        };
        let silent = last.answer.is_empty() && last.steps.is_empty();
        if !(last.prompt.is_empty() || last.command && silent) {
            return self.turns.push_back(last);
        }
        let Some(before) = self.turns.back_mut() else {
            if !silent {
                self.turns.push_back(last);
            }
            return;
        };
        if silent && !last.ended && !last.command {
            return;
        }
        before.end = last.end;
        if silent {
            return;
        }
        let start = match before.answer.len() {
            0 => 0,
            said => said + 2,
        };
        add(&mut before.answer, &last.answer, RESULT_LIMIT);
        before.steps.extend(last.steps.into_iter().map(|mut step| {
            if let Some(steer) = &mut step.steer {
                steer.after = (steer.after + start).min(before.answer.len());
            }
            step
        }));
        (before.until, before.ended, before.over) = (last.until, last.ended, last.over);
        before.stop = last.stop;
    }
}

/// Hands over each line that is read. In place of one that no agent writes, an empty one.
pub(super) fn lines(
    mut from: impl BufRead,
    mut each: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let most = FRAME_LIMIT as u64 + 1;
        if from.by_ref().take(most).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.len() > FRAME_LIMIT && !line.ends_with(b"\n") {
            from.skip_until(b'\n')?;
            line.clear();
        }
        each(&line)?;
    }
}

fn time(at: &Value) -> Option<u64> {
    moment(at.as_str()?)
}

pub(super) fn moment(at: &str) -> Option<u64> {
    let at: jiff::Timestamp = at.parse().ok()?;
    at.as_millisecond().try_into().ok()
}

fn missing(agent: Provider) -> io::Error {
    invalid(&format!("{agent:?} no longer has a file of this session."))
}

fn went_on() -> io::Error {
    invalid(
        "The session went on since this chat was made, and no longer fits what the chat shows. Nothing was sent or changed. Choose Resume in New Chat for it again in Agents, then send your message there.",
    )
}

impl Chats {
    /// The chat that goes on with the session: a new one, or the one made for it before, unless
    /// the session went on since. One that nobody has written in takes in what is new instead.
    pub fn continue_cli_session(
        &self,
        from: &CliSession<'_>,
        permission: &str,
    ) -> io::Result<Uuid> {
        let agent = from.agent;
        if !matches!(agent, Provider::Claude | Provider::Codex) {
            return Err(invalid(
                "Only sessions of Claude and Codex can go on in a chat. Resume this one in a terminal.",
            ));
        }
        if !options::permissions(agent).contains(&permission) {
            return Err(invalid("Choose one of the agent's permission modes"));
        }
        let source = from.id.parse::<Uuid>().map_err(|_| missing(agent))?;
        let source = source.to_string();
        let cwd = from.cwd.canonicalize().ok().filter(|cwd| cwd.is_dir());
        let cwd = cwd.ok_or_else(|| invalid("The session’s original folder is unavailable."))?;
        let talk = if agent == Provider::Codex {
            threads::check_version()?;
            codex::read(from.home, &source)?
        } else {
            claude::read(from.log)?
        };
        let Some(last) = talk.turns.back() else {
            return Err(invalid("Nothing was said in this session yet."));
        };
        if last.end.is_empty() {
            return Err(invalid(
                "This session is from an earlier Codex, which did not keep where its turns end. Resume it in a terminal.",
            ));
        }
        let message = last.end.clone();
        self.add_cli_session(from, &source, &cwd, &message, talk, permission)
    }

    fn add_cli_session(
        &self,
        from: &CliSession<'_>,
        source: &str,
        cwd: &Path,
        message: &str,
        talk: Talk,
        permission: &str,
    ) -> io::Result<Uuid> {
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let found = |sql: &str, values: &[&dyn rusqlite::ToSql]| -> io::Result<Option<String>> {
            tx.query_row(sql, values, |r| r.get(0))
                .optional()
                .map_err(db_err)
        };
        let clears = if inbox::has(&tx, "chat_context_clears")? {
            "AND NOT EXISTS(SELECT 1 FROM chat_context_clears x
                WHERE x.chat=s.chat AND x.after_turn>=t.number)"
        } else {
            ""
        };
        // One that was taken back to before that place, or cleared since, no longer knows it.
        let made = found(
            &format!(
                "SELECT s.chat FROM chat_cli_sessions s JOIN chats c ON c.id=s.chat
                    JOIN chat_forks f ON f.chat=s.chat AND f.source=s.source
                    JOIN turns t ON t.chat=s.chat JOIN chat_turn_ends e ON e.session=t.session
                 WHERE s.source=? AND s.message=? AND s.size IS ? AND c.provider=?
                    AND e.thread=s.source AND e.message=s.message {clears}
                 ORDER BY c.rowid DESC LIMIT 1"
            ),
            params![source, message, talk.size, from.agent.name()],
        )?;
        let run = |sql: &str, values: &[&dyn rusqlite::ToSql]| {
            tx.execute(sql, values).map(drop).map_err(db_err)
        };
        // One that nobody has written in may do no more than a new one could by now.
        let hold = |id: &str| {
            let modes = options::permissions(from.agent).iter();
            let wider: Vec<_> = modes.skip_while(|mode| **mode != permission).collect();
            run(
                "UPDATE chat_options SET permission=?
                 WHERE chat=? AND permission IN (SELECT value FROM json_each(?))",
                params![permission, id, serde_json::to_string(&wider)?],
            )?;
            if talk.plan {
                plans::set(&tx, id, true)?;
            }
            Ok::<_, io::Error>(())
        };
        if let Some(id) = made {
            let unused = format!(
                "SELECT c.id FROM chats c JOIN chat_forks f ON f.chat=c.id WHERE c.id=? AND {UNUSED}"
            );
            if found(&unused, &[&id])?.is_some() {
                hold(&id)?;
                tx.commit().map_err(db_err)?;
            }
            return id.parse().map_err(io::Error::other);
        }
        let unused = found(
            &format!(
                "SELECT s.chat FROM chat_cli_sessions s JOIN chats c ON c.id=s.chat
                    JOIN chat_forks f ON f.chat=s.chat AND f.source=s.source
                    JOIN chat_rewinds r ON r.chat=s.chat AND r.thread=s.source AND r.message=s.message
                 WHERE s.source=? AND c.provider=? AND {UNUSED}
                 ORDER BY c.rowid DESC LIMIT 1"
            ),
            params![source, from.agent.name()],
        )?;
        let old: Option<u64> = match &unused {
            Some(id) => tx
                .query_row("SELECT max(number) FROM turns WHERE chat=?", [id], |r| {
                    r.get(0)
                })
                .map_err(db_err)?,
            None => None,
        };
        let id = unused.clone().unwrap_or_else(|| Uuid::new_v4().to_string());
        if unused.is_some() {
            hold(&id)?;
        } else {
            run(
                "INSERT INTO chats(id,cwd,provider,created) VALUES(?,?,?,?)",
                params![
                    id,
                    serde_json::to_vec(cwd.as_os_str())?,
                    from.agent.name(),
                    now()
                ],
            )?;
            run(
                "INSERT INTO chat_options(chat,permission) VALUES(?,?)",
                params![id, permission],
            )?;
            if from.agent == Provider::Claude {
                plans::set(&tx, &id, talk.plan)?;
            }
            titles::found(&tx, id.parse().map_err(io::Error::other)?, from.title)?;
        }
        let home = serde_json::to_vec(from.home.as_os_str())?;
        for turn in talk.turns {
            let session = Uuid::new_v4().to_string();
            // What is shown can start in the middle of a turn.
            let prompt = Some(turn.prompt).filter(|said| !said.is_empty());
            let prompt = prompt.as_deref().unwrap_or("…");
            let state = if turn.over {
                "completed"
            } else {
                "interrupted"
            };
            run(
                "INSERT INTO turns(chat,session,state,prompt,answer,steps,created,finished)
                 VALUES(?,?,?,?,?,?,?,?)",
                params![
                    id,
                    session,
                    state,
                    prompt,
                    turn.answer,
                    serde_json::to_string(&turn.steps)?,
                    turn.began,
                    turn.until
                ],
            )?;
            if !turn.end.is_empty() {
                run(
                    "INSERT INTO chat_turn_ends(session,thread,message,home) VALUES(?,?,?,?)",
                    params![session, source, turn.end, home],
                )?;
            }
        }
        // Only now, so that the number of none of them is given to another turn.
        if let Some(old) = old {
            run(
                "DELETE FROM chat_turn_ends WHERE session IN
                    (SELECT session FROM turns WHERE chat=? AND number<=?)",
                params![id, old],
            )?;
            run(
                "DELETE FROM turns WHERE chat=? AND number<=?",
                params![id, old],
            )?;
        }
        run(
            "INSERT OR REPLACE INTO chat_forks(chat,source,through)
             SELECT ?1,?2,max(number) FROM turns WHERE chat=?1",
            params![id, source],
        )?;
        run(
            "INSERT OR REPLACE INTO chat_rewinds(chat,thread,message) VALUES(?,?,?)",
            params![id, source, message],
        )?;
        run(
            "INSERT OR REPLACE INTO chat_cli_sessions(chat,source,message,size,earlier,summarized)
             VALUES(?,?,?,?,?,?)",
            params![
                id,
                source,
                message,
                talk.size,
                talk.unshown.earlier,
                talk.unshown.summarized
            ],
        )?;
        tx.commit().map_err(db_err)?;
        id.parse().map_err(io::Error::other)
    }

    /// What the chat does not show of the session it was made from, if it was.
    pub(super) fn unshown(&self, chat: Uuid) -> io::Result<Option<Unshown>> {
        self.db
            .query_row(
                "SELECT earlier,summarized OR EXISTS(SELECT 1 FROM turns t JOIN chat_forks f ON f.chat=t.chat
                    WHERE t.chat=s.chat AND t.number<=f.through AND instr(t.steps,?2))
                 FROM chat_cli_sessions s WHERE chat=?1",
                params![
                    chat.to_string(),
                    format!("\"action\":\"{}\"", steps::COMPACTED)
                ],
                |r| {
                    Ok(Unshown {
                        earlier: r.get(0)?,
                        summarized: r.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)
    }

    /// Whether the session a chat was made from still stands so that a fork of it knows what the
    /// chat shows and no more. Claude also finds only the places on the branch it goes on with.
    /// Any other chat's first turn finds that out by itself.
    pub(super) fn check_cli_session(
        &self,
        chat: Uuid,
        thread: &str,
        message: &str,
        home: &Path,
    ) -> io::Result<()> {
        let made: Option<(String, Option<u64>)> = self
            .db
            .query_row(
                "SELECT (SELECT provider FROM chats WHERE id=chat),size FROM chat_cli_sessions
                 WHERE chat=? AND source=? AND (message=? OR size IS NULL)",
                params![chat.to_string(), thread, message],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let same = match made {
            Some((agent, _)) if agent == Provider::Claude.name() => {
                claude::leads_to(home, thread, message)?
            }
            Some((_, Some(size))) => codex::read(home, thread)?.size == Some(size),
            _ => true,
        };
        if same { Ok(()) } else { Err(went_on()) }
    }
}

#[cfg(test)]
mod tests;
