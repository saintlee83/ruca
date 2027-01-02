//! Orca's Rewind to here: a chat goes back to just before one of the user's messages.
//!
//! Going back only changes the chat database and starts no agent. The chat then waits without a
//! session of its own, and `chat_rewinds` says where its next turn forks the agent's earlier one.
//! That session is only read, never written to, and a turn that could not start leaves the
//! fork for the next one to make. Claude forks as it starts the turn. Codex, OpenCode and Copilot fork
//! in a step before it, after which the chat has a session again. Gemini can't fork: its next turn
//! begins a new session, and is told what was said before.
//!
//! Until the agent gets another message, the rewind can be undone: see `undo.rs`.
use super::{
    Chats, Provider, Uuid, accounts, bots::inbox, context_usage, db_err, delegation::Agent,
    invalid, params,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::Command,
};

mod cli_session;
mod codex;
mod files;
mod fork;
mod retell;
mod sessions;
mod undo;
pub use cli_session::{CliSession, CliTurns, Unshown};
pub(super) use codex::TOO_OLD;
pub use files::Files;
pub(super) use fork::COPIED;
pub use fork::Forked;
pub use retell::RETOLD;
pub(super) use sessions::home as session_home;
pub use undo::Undo;
pub(super) use undo::end;

/// `chat_turn_ends`: the last message of a turn in Claude's session, or Codex's own turn, and the
/// folder the agent keeps that in. Of OpenCode and Copilot no message is kept: the time says where
/// a turn is in their sessions. `chat_rewinds`: the session the chat's next turn forks, and the
/// message or turn it ends with. A Gemini chat has no session there, and its own last turn that
/// Gemini is told of.
/// `chat_rewound_turns`: turns that are gone, whose tokens were spent all the same.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    // An earlier Ruca knows no fork and starts a new session, which then is the chat's.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_turn_ends(
            session TEXT PRIMARY KEY,thread TEXT NOT NULL,message TEXT NOT NULL,home BLOB NOT NULL);
         CREATE TABLE IF NOT EXISTS chat_rewinds(
            chat TEXT PRIMARY KEY,thread TEXT NOT NULL,message TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS chat_rewound_turns(
            session TEXT PRIMARY KEY,chat TEXT NOT NULL,created INTEGER NOT NULL);
         CREATE TRIGGER IF NOT EXISTS chat_rewind_done AFTER UPDATE OF thread ON chats
            WHEN NEW.thread IS NOT NULL
         BEGIN DELETE FROM chat_rewinds WHERE chat=NEW.id; END;",
    )
    .and_then(|()| db.execute_batch(files::TABLE))
    .and_then(|()| db.execute_batch(fork::TABLES))
    .and_then(|()| db.execute_batch(undo::TABLE))
    .and_then(|()| db.execute_batch(cli_session::TABLE))
    .map_err(db_err)
}

/// The turns of chat ?1 that go, from ?2 on.
const TURNS: &str = "(SELECT session FROM turns WHERE chat=?1 AND number>=?2)";
/// Those and what they asked.
const ASKED: &str = "(SELECT session FROM turns WHERE chat=?1 AND number>=?2
    UNION SELECT item FROM chat_asks WHERE session IN
        (SELECT session FROM turns WHERE chat=?1 AND number>=?2))";
/// Every table that names a turn, by the column that does, and which rows go with it, first out of
/// the chat and then for good. The turns themselves go last. What stays is listed in the tests, with
/// why.
const GOES: &[(&str, &str, &str)] = &[
    ("chat_plans", "id", ASKED),
    ("chat_asks", "session", TURNS),
    ("chat_ask_turns", "session", TURNS),
    ("chat_steers", "session", TURNS),
    ("chat_steer_turns", "session", TURNS),
    ("chat_subagent_stops", "session", TURNS),
    ("chat_turn_retries", "session", TURNS),
    ("chat_dock_cleared", "session", TURNS),
    ("chat_questions", "session", TURNS),
    ("chat_async_questions", "session", TURNS),
    ("chat_question_turns", "session", TURNS),
    ("chat_tool_approvals", "session", TURNS),
    ("chat_approval_turns", "session", TURNS),
    ("chat_usage_limits", "session", TURNS),
    ("chat_signed_out", "session", TURNS),
    ("stopped_turns", "session", TURNS),
    ("chat_send_now", "session", TURNS),
    ("chat_stops", "session", TURNS),
    ("chat_turn_ends", "session", TURNS),
    ("chat_file_snapshots", "session", TURNS),
    ("chat_mcp_servers", "turn", TURNS),
    ("turns", "session", TURNS),
];
/// The pictures of those turns that no earlier one has too.
const PICTURES: &str = "(WITH used(number,id) AS (
        SELECT t.number,i.value FROM turns t,json_each(t.image_ids) i WHERE t.chat=?1
        UNION SELECT t.number,i.value FROM turns t,json_each(t.steps) s,
            json_each(s.value,'$.steer.images') i WHERE t.chat=?1)
    SELECT id FROM used WHERE number>=?2 EXCEPT SELECT id FROM used WHERE number<?2)";
/// The files of those turns that no earlier one has too, by the lines about them. An answer to the
/// agent's questions can have some.
const FILES: &str = "(WITH used(number,id) AS (
        SELECT t.number,a.id FROM turns t JOIN chat_attachments a
            ON a.chat=t.chat AND instr(t.prompt,a.id)
        WHERE t.chat=?1 AND instr(t.prompt,'chat-files')
        UNION SELECT t.number,a.id FROM turns t,json_each(t.steps) s JOIN chat_attachments a
            ON a.chat=t.chat AND instr(json_extract(s.value,'$.target'),a.id)
        WHERE t.chat=?1 AND instr(t.steps,'chat-files')
            AND json_extract(s.value,'$.steer') IS NOT NULL
        UNION SELECT t.number,a.id FROM turns t JOIN chat_asks q ON q.session=t.session
            JOIN chat_attachments a ON a.chat=t.chat AND instr(q.said,a.id)
        WHERE t.chat=?1 AND instr(q.said,'chat-files'))
    SELECT id FROM used WHERE number>=?2 EXCEPT SELECT id FROM used WHERE number<?2)";
/// The pictures the agent and its tools made in those turns, those of its subagents among them.
const MADE: &str = "(SELECT s.atom FROM turns t,json_tree(t.steps) s
    WHERE t.chat=?1 AND t.number>=?2 AND s.type='text'
        AND (s.key='image' OR s.path LIKE '%.returned'))";

/// A place in one of the agent's sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Point {
    thread: String,
    message: String,
    home: PathBuf,
}

/// Where the agent's conversation was before a turn.
#[derive(Debug, PartialEq, Eq)]
enum Before {
    /// Nowhere: the turn began it.
    Start,
    At(Point),
    Unknown,
}

/// What going back takes away, as the user was shown it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rewind {
    pub chat: Uuid,
    pub agent: Provider,
    /// The turn of the message that returns to the composer, with its text and pictures.
    pub turn: u64,
    pub prompt: String,
    pub images: Vec<Uuid>,
    /// The user's messages after it.
    pub later: u64,
    /// Pictures of those.
    pub pictures: u64,
    /// Files of those, and of the user's answers in the turns after this one.
    pub files: u64,
    /// Files of the user's answers in this turn.
    pub answered: u64,
    /// Where the agent goes on from. None when the next message starts a new session.
    from: Option<Point>,
    /// The chat's last turn, and how it ended.
    last: (u64, String, String),
}

impl Rewind {
    pub fn starts_over(&self) -> bool {
        self.from.is_none()
    }

    /// The agent starts a new session, and is told up to `RETOLD` bytes of what the chat shows.
    pub fn retells(&self) -> bool {
        self.from
            .as_ref()
            .is_some_and(|from| from.thread.is_empty())
    }
}

/// Where the Claude started by `cmd` keeps its sessions.
pub(super) fn claude_home(cmd: &Command, cwd: &Path) -> Option<PathBuf> {
    folder(cmd, cwd, "CLAUDE_CONFIG_DIR", ".claude")
}

/// What `name` is for the agent started by `cmd`, unless it is empty.
fn variable(cmd: &Command, name: &str) -> Option<OsString> {
    let set = match cmd.get_envs().find(|(known, _)| *known == name) {
        Some((_, value)) => value.map(OsString::from),
        None => env::var_os(name),
    };
    set.filter(|value| !value.is_empty())
}

/// The folder that `name` has for the agent started by `cmd`, or else `usual` in the home.
pub(super) fn folder(cmd: &Command, cwd: &Path, name: &str, usual: &str) -> Option<PathBuf> {
    match variable(cmd, name) {
        Some(dir) => Some(cwd.join(dir)),
        None => Some(dirs::home_dir()?.join(usual)),
    }
}

fn gone(agent: Provider) -> io::Error {
    invalid(&format!(
        "{agent:?}'s own record of this conversation no longer has that place. Choose another message, or start a new chat."
    ))
}

fn went_on() -> io::Error {
    invalid(
        "This chat went on since you were asked. Nothing was changed. Check it, then try again.",
    )
}

fn unforked(agent: Provider, why: &io::Error) -> io::Error {
    invalid(&format!(
        "{agent:?} could not fork its conversation for this chat, so nothing was sent. Send this message again to retry. {agent:?} said: {why}"
    ))
}

/// Makes sure that the agent's session still has the place, and that Claude has not summarized it
/// since: a fork can start from a summary, which would tell the agent what came later. For a chat
/// that can be of a session of the agent's own, see `Chats::check_place`.
fn check_session(agent: Provider, point: &Point) -> io::Result<()> {
    match agent {
        Provider::Codex => return codex::check_session(point),
        Provider::OpenCode | Provider::Copilot => return sessions::check_session(agent, point),
        // What Gemini is told is in the chat itself.
        Provider::Gemini => return Ok(()),
        _ => {}
    }
    let name = format!("{}.jsonl", point.thread);
    let here = format!("\"uuid\":\"{}\"", point.message);
    let folders = fs::read_dir(point.home.join("projects"))
        .into_iter()
        .flatten();
    for folder in folders.flatten() {
        let Ok(file) = File::open(folder.path().join(&name)) else {
            continue;
        };
        let mut file = BufReader::new(file);
        let (mut line, mut found) = (Vec::new(), false);
        while file.read_until(b'\n', &mut line)? > 0 {
            let text = String::from_utf8_lossy(&line);
            if found && text.contains("\"subtype\":\"compact_boundary\"") {
                return Err(invalid(
                    "Claude has summarized the conversation since that point and can't forget what came after. Choose a later message, or start a new chat.",
                ));
            }
            found |= text.contains(&here);
            line.clear();
        }
        if found {
            return Ok(());
        }
    }
    Err(gone(agent))
}

impl Chats {
    /// Keeps how far Claude's session has come with this turn, by a message of its output.
    pub(super) fn turn_reached(
        &self,
        turn: Uuid,
        event: &Value,
        home: Option<&Path>,
    ) -> io::Result<()> {
        let id = |name: &str| {
            let id = event[name].as_str()?.parse::<Uuid>().ok()?;
            Some(id.to_string())
        };
        if !matches!(event["type"].as_str(), Some("assistant" | "user"))
            || !event["parent_tool_use_id"].is_null()
        {
            return Ok(());
        }
        let (Some(thread), Some(message), Some(home)) = (id("session_id"), id("uuid"), home) else {
            return Ok(());
        };
        self.keep_end(turn, &thread, &message, home)
    }

    fn keep_end(&self, turn: Uuid, thread: &str, message: &str, home: &Path) -> io::Result<()> {
        self.db
            .execute(
                "INSERT INTO chat_turn_ends(session,thread,message,home) VALUES(?,?,?,?)
                 ON CONFLICT(session) DO UPDATE SET thread=excluded.thread,
                    message=excluded.message,home=excluded.home",
                params![
                    turn.to_string(),
                    thread,
                    message,
                    serde_json::to_vec(home.as_os_str())?
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// The session the chat's next turn forks, and the message the fork ends with.
    pub fn pending_fork(&self, chat: Uuid) -> io::Result<Option<(String, String)>> {
        self.db
            .query_row(
                "SELECT thread,message FROM chat_rewinds WHERE chat=?",
                [chat.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)
    }

    /// How Claude is told which conversation it goes on with.
    pub(super) fn claude_resume(
        &self,
        chat: Uuid,
        previous: Option<&str>,
    ) -> io::Result<Vec<String>> {
        if let Some(thread) = previous {
            return Ok(vec!["--resume".into(), thread.into()]);
        }
        let Some((thread, message)) = self.pending_fork(chat)? else {
            return Ok(vec![]);
        };
        // The chat this one was forked from can have gone on since.
        if let Some(home) = self.thread_home(&thread)? {
            self.check_cli_session(chat, &thread, &message, &home)?;
            let point = Point {
                thread: thread.clone(),
                message: message.clone(),
                home,
            };
            check_session(Provider::Claude, &point)?;
        }
        Ok(vec![
            "--resume".into(),
            thread,
            "--resume-session-at".into(),
            message,
            "--fork-session".into(),
        ])
    }

    /// Makes sure that the agent can go on from there, before anything is taken back or copied.
    fn check_place(&self, chat: Uuid, agent: Provider, point: &Point) -> io::Result<()> {
        check_session(agent, point)?;
        self.check_cli_session(chat, &point.thread, &point.message, &point.home)
    }

    /// Whether this kind of chat can go back at all.
    pub fn rewinds(&self, chat: Uuid) -> io::Result<bool> {
        let info = self.info(chat)?;
        Ok(info.provider != Provider::Unsupported
            && info.imported.is_none()
            && !self.managed(chat)?)
    }

    /// How far the agent's session had come with a turn, where that is known.
    fn turn_end(&self, session: &str) -> io::Result<Option<Point>> {
        let point: Option<(String, String, Vec<u8>)> = self
            .db
            .query_row(
                "SELECT thread,message,home FROM chat_turn_ends WHERE session=?",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;
        point
            .map(|(thread, message, home)| {
                let home = serde_json::from_slice::<OsString>(&home)?.into();
                Ok(Point {
                    thread,
                    message,
                    home,
                })
            })
            .transpose()
    }

    /// The folder with one of the agent's sessions, if a turn that Ruca still has was in it.
    fn thread_home(&self, thread: &str) -> io::Result<Option<PathBuf>> {
        self.home(
            "SELECT home FROM chat_turn_ends WHERE thread=? LIMIT 1",
            thread,
        )
    }

    /// The one with the session of the chat's newest turn that has an end.
    fn last_home(&self, chat: &str) -> io::Result<Option<PathBuf>> {
        let sql = "SELECT home FROM turns JOIN chat_turn_ends USING(session) WHERE turns.chat=?
             ORDER BY number DESC LIMIT 1";
        self.home(sql, chat)
    }

    fn home(&self, sql: &str, of: &str) -> io::Result<Option<PathBuf>> {
        let home: Option<Vec<u8>> = self
            .db
            .query_row(sql, [of], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        let home = home.map(|home| serde_json::from_slice::<OsString>(&home));
        Ok(home.transpose()?.map(PathBuf::from))
    }

    /// Where the agent's conversation was before the turn, by what the chat has of the one before.
    fn before_turn(&self, agent: Provider, chat: &str, turn: u64) -> io::Result<Before> {
        let before: Option<(u64, String)> = self
            .db
            .query_row(
                "SELECT number,session FROM turns WHERE chat=? AND number<? ORDER BY number DESC LIMIT 1",
                params![chat, turn],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((number, session)) = before else {
            return Ok(Before::Start);
        };
        if inbox::has(&self.db, "chat_context_clears")?
            && self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_context_clears WHERE chat=? AND after_turn=?)",
                    params![chat, number],
                    |r| r.get(0),
                )
                .map_err(db_err)?
        {
            return Ok(Before::Start);
        }
        if agent == Provider::Gemini {
            return Ok(Before::At(Point {
                thread: String::new(),
                message: number.to_string(),
                home: PathBuf::new(),
            }));
        }
        Ok(self.turn_end(&session)?.map_or(Before::Unknown, Before::At))
    }

    /// The same by the agent's own files, for a turn after one that was stopped before the agent
    /// said anything, or that could not start. OpenCode's and Copilot's say it for every turn.
    fn told_before(&self, agent: Provider, chat: Uuid, turn: u64) -> io::Result<Before> {
        let key = chat.to_string();
        // What the agent said next, in this turn or a later one, came after all that is before it.
        let (sent, next, number): (u64, Option<String>, Option<u64>) = self
            .db
            .query_row(
                "SELECT m.created,t.session,t.number FROM turns m LEFT JOIN turns t ON t.chat=m.chat
                    AND t.number>=m.number AND t.session IN (SELECT session FROM chat_turn_ends)
                 WHERE m.chat=? AND m.number=? ORDER BY t.number LIMIT 1",
                params![key, turn],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        // Since the context was cleared, the agent's sessions say nothing of what was before.
        if inbox::has(&self.db, "chat_context_clears")?
            && self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM chat_context_clears
                        WHERE chat=?1 AND after_turn>=?2 AND (?3 IS NULL OR after_turn<?3))",
                    params![key, turn, number],
                    |r| r.get(0),
                )
                .map_err(db_err)?
        {
            return Ok(Before::Unknown);
        }
        let usual = || -> io::Result<_> { Ok(sessions::usual_home(agent, &self.info(chat)?.cwd)) };
        let next = next.map(|session| self.turn_end(&session)).transpose()?;
        let (thread, end, home) = match (next.flatten(), self.thread(chat)?) {
            (Some(next), _) => (next.thread, Some(next.message), Some(next.home)),
            (None, Some(thread)) => {
                // The agent can have made this one for a message that then did not reach it.
                let home = match self.thread_home(&thread)? {
                    None => self.last_home(&key)?,
                    home => home,
                };
                (thread, None, home)
            }
            // No session began since the chat waits for one.
            (None, None) => {
                let Some((thread, message)) = self.pending_fork(chat)? else {
                    return Ok(Before::Start);
                };
                let home = match self.thread_home(&thread)? {
                    None => usual()?,
                    home => home,
                };
                return Ok(home.map_or(Before::Unknown, |home| {
                    Before::At(Point {
                        thread,
                        message,
                        home,
                    })
                }));
            }
        };
        let home = match home {
            None => usual()?,
            home => home,
        };
        match home {
            Some(home) if agent == Provider::Codex => codex::before(&home, &thread, sent),
            Some(home) if sessions::kept_by(agent) => {
                self.check_clock(agent, &key, turn, sent)?;
                let since = self.reached_before(&key, turn)?;
                sessions::before(agent, &home, &thread, since, sent)
            }
            Some(home) => cli_session::claude::before(&home, &thread, end.as_deref(), sent),
            None => Ok(Before::Unknown),
        }
    }

    /// Makes sure that nothing runs in the chat, waits to run or goes on with it in a terminal.
    fn check_idle(&self, chat: Uuid) -> io::Result<()> {
        let info = self.info(chat)?;
        let key = chat.to_string();
        let has = |sql: &str| {
            self.db
                .query_row(sql, [&key], |r| r.get::<_, bool>(0))
                .map_err(db_err)
        };
        if has("SELECT EXISTS(SELECT 1 FROM turns WHERE chat=? AND state IN ('queued','running'))")?
        {
            return Err(invalid(&format!(
                "{:?} is working in this chat. Wait until it is done or stop it, then try again.",
                info.provider
            )));
        }
        if has("SELECT EXISTS(SELECT 1 FROM chat_prompts WHERE chat=?)")?
            || !self.pending_queue_recoveries(chat)?.is_empty()
        {
            return Err(invalid(
                "Send or delete the queued messages first, then try again.",
            ));
        }
        if self.linked_cli(chat, &info.cwd)? {
            return Err(invalid(
                "This chat is open in a terminal. Close it there first, then try again.",
            ));
        }
        Ok(())
    }

    /// `told`: where the agent's own files say it was before the turn, if the chat does not.
    fn rewind_in_snapshot(&self, chat: Uuid, turn: u64, told: Before) -> io::Result<Rewind> {
        let info = self.info(chat)?;
        let key = chat.to_string();
        if !self.rewinds(chat)? {
            return Err(invalid("This chat can't go back to an earlier message."));
        }
        if info.account.is_some_and(|account| !account.active) {
            return Err(accounts::revoked());
        }
        self.check_idle(chat)?;
        let gone = || invalid("This message is no longer in the chat.");
        let (prompt, images): (String, String) = self
            .db
            .query_row(
                "SELECT prompt,image_ids FROM turns WHERE chat=? AND number=?",
                params![key, turn],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?
            .ok_or_else(gone)?;
        let images: Vec<Uuid> = serde_json::from_str(&images)?;
        let last = self
            .db
            .query_row(
                "SELECT number,session,state FROM turns WHERE chat=? ORDER BY number DESC LIMIT 1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(db_err)?;
        let later = self
            .db
            .query_row(
                "SELECT count(*)-1+coalesce(sum((SELECT count(*) FROM json_each(steps) s
                    WHERE json_extract(s.value,'$.steer') IS NOT NULL)),0)
                 FROM turns WHERE chat=? AND number>=?",
                params![key, turn],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let pictures: u64 = self
            .db
            .query_row(
                &format!("SELECT count(*) FROM {PICTURES} WHERE id NOT IN (SELECT value FROM json_each(?3))"),
                params![key, turn, serde_json::to_string(&images)?],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let (files, answered): (u64, u64) = self
            .db
            .query_row(
                &format!(
                    "SELECT count(*)-coalesce(sum(answered),0),coalesce(sum(answered),0) FROM
                        (SELECT EXISTS(SELECT 1 FROM chat_asks q JOIN turns t ON t.session=q.session
                            WHERE t.chat=?1 AND t.number=?2 AND instr(q.said,id)) AS answered
                         FROM {FILES} WHERE NOT instr(?3,id))"
                ),
                params![key, turn, prompt],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db_err)?;
        let agent = info.provider;
        let before = match self.before_turn(agent, &key, turn)? {
            Before::Unknown => told,
            Before::At(_) if sessions::kept_by(agent) && told != Before::Unknown => told,
            known => known,
        };
        Ok(Rewind {
            chat,
            agent,
            turn,
            prompt,
            images,
            later,
            pictures,
            files,
            answered,
            from: match before {
                Before::Start => None,
                Before::At(point) => Some(point),
                Before::Unknown => {
                    return Err(invalid(&format!(
                        "Ruca has no record of where {agent:?} was before this message: the turn before it ran in an earlier Ruca, or ended before {agent:?} answered. Choose another message.",
                    )));
                }
            },
            last,
        })
    }

    /// What going back to just before this message takes away, or why the chat can't.
    pub fn review_rewind(&self, chat: Uuid, turn: u64) -> io::Result<Rewind> {
        self.reconcile(chat)?;
        let agent = self.info(chat)?.provider;
        if agent == Provider::Codex && self.rewinds(chat)? {
            self.find_codex_end(chat, turn)?;
        }
        // Read before the snapshot, as such a file can be large.
        let told = match self.before_turn(agent, &chat.to_string(), turn)? {
            Before::Unknown => self.told_before(agent, chat, turn),
            Before::At(_) if sessions::kept_by(agent) => self.told_before(agent, chat, turn),
            _ => Ok(Before::Unknown),
        };
        let told = match told {
            // There is no other record of where these were.
            Err(e) if sessions::kept_by(agent) && e.kind() != io::ErrorKind::NotFound => {
                return Err(e);
            }
            told => told.unwrap_or(Before::Unknown),
        };
        let tx = self.db.unchecked_transaction().map_err(db_err)?;
        let rewind = self.rewind_in_snapshot(chat, turn, told)?;
        tx.commit().map_err(db_err)?;
        if let Some(from) = &rewind.from {
            // First, as another version can keep its sessions elsewhere.
            if sessions::kept_by(agent) {
                let (exe, handoff) = (agent.executable()?, false);
                sessions::check_version(agent, &Agent { exe, handoff }, from)?;
            }
            self.check_place(chat, agent, from)?;
            if agent == Provider::Codex {
                codex::check_version()?;
            }
        }
        Ok(rewind)
    }

    /// Goes back as the user was `shown`, all of it or nothing.
    pub fn rewind(&self, shown: &Rewind) -> io::Result<()> {
        self.go_back(shown, None)
    }

    /// `files`: the snapshot of the workspace from before its files went back with the chat.
    fn go_back(&self, shown: &Rewind, files: Option<Uuid>) -> io::Result<()> {
        self.reconcile(shown.chat)?;
        if let Some(from) = &shown.from {
            self.check_place(shown.chat, shown.agent, from)?;
        }
        // No terminal takes the conversation up meanwhile.
        self.store.with_starts_paused(|| {
            let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(db_err)?;
            let told = shown.from.clone().map_or(Before::Start, Before::At);
            if self.rewind_in_snapshot(shown.chat, shown.turn, told)? != *shown {
                return Err(went_on());
            }
            let key = shown.chat.to_string();
            let run = |sql: &str| {
                tx.execute(sql, params![key, shown.turn])
                    .map_err(db_err)
                    .map(|_| ())
            };
            run(&format!(
                "INSERT INTO chat_rewound_turns(session,chat,created)
                 SELECT session,chat,created FROM turns t
                 WHERE chat=?1 AND number>=?2 AND state='completed' AND NOT {COPIED}"
            ))?;
            undo::put_away(&tx, &key, shown.turn, files)?;
            run("UPDATE chat_prompt_cache SET compacted=NULL WHERE chat=?1 AND compacted>=?2")?;
            // A number of those can be free again, once an import with later ones is removed.
            run("UPDATE chat_forks SET through=?2-1 WHERE chat=?1 AND through>=?2")?;
            context_usage::forget(&tx, &key)?;
            tx.execute("UPDATE chats SET thread=NULL WHERE id=?", [&key])
                .map_err(db_err)?;
            if let Some(from) = &shown.from {
                tx.execute(
                    "INSERT INTO chat_rewinds(chat,thread,message) VALUES(?,?,?)",
                    params![key, from.thread, from.message],
                )
                .map_err(db_err)?;
            }
            undo::offer(&tx, &key)?;
            tx.commit().map_err(db_err)?;
            self.tidy_files();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
