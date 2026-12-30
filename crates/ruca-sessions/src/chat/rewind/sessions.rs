//! The sessions of OpenCode and Copilot: how far one was before a turn, and the fork the chat's next
//! turn needs. Both write down what happens with its time, and copy a session up to any of these
//! entries, without a sign-in and without asking a model. Tried with OpenCode 1.4.0 and 1.19.6 and
//! with Copilot 1.0.90 to 1.0.129.
use super::{
    Before, Chats, OptionalExtension, Point, Provider, Uuid,
    cli_session::{lines, moment},
    db_err, folder, gone, invalid, params, unforked, variable,
};
use crate::chat::{
    Conversation, copilot, delegation::Agent, opencode, opencode_server, opencode_store::Database,
};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, BufReader},
    path::{Path, PathBuf},
    process::Command,
};

/// A message of OpenCode's, or an event of Copilot's.
struct Entry {
    id: String,
    /// When it was written, in milliseconds.
    at: u64,
    /// A message. Copilot also notes how it was started and set up.
    said: bool,
    /// Sequence numbers, types and timestamps survive a fork in OpenCode 2, unlike IDs.
    sequence: Option<(u64, String)>,
}

/// What `entries` can read.
pub(super) fn kept_by(agent: Provider) -> bool {
    matches!(agent, Provider::OpenCode | Provider::Copilot)
}

/// Where the agent started by `cmd` keeps its sessions: OpenCode's database, or Copilot's folder.
pub(in crate::chat) fn home(agent: Provider, cmd: &Command, cwd: &Path) -> Option<PathBuf> {
    match agent {
        Provider::OpenCode => {
            let data = folder(cmd, cwd, "XDG_DATA_HOME", ".local/share")?.join("opencode");
            // A name in that folder, or a path.
            let name = variable(cmd, "OPENCODE_DB").unwrap_or_else(|| "opencode.db".into());
            Some(data.join(name))
        }
        Provider::Copilot => folder(cmd, cwd, "COPILOT_HOME", ".copilot"),
        _ => None,
    }
}

/// The same for the agent as Ruca would start it now.
pub(super) fn usual_home(agent: Provider, cwd: &Path) -> Option<PathBuf> {
    if !kept_by(agent) {
        return None;
    }
    let exe = agent.executable().ok()?;
    let handoff = false;
    home(agent, &Agent { exe, handoff }.command(), cwd)
}

/// All that a session holds, in its order.
fn entries(agent: Provider, home: &Path, session: &str) -> io::Result<Vec<Entry>> {
    if !agent.valid_session(session) {
        return Err(invalid("invalid saved provider session ID"));
    }
    if agent == Provider::OpenCode {
        let store = Database::open(home)?;
        let second = store.second(session).map_err(db_err)?;
        let sql = if second {
            "SELECT id,time_created,seq,type FROM session_message WHERE session_id=? ORDER BY seq"
        } else {
            "SELECT id,time_created FROM message WHERE session_id=? ORDER BY time_created,id"
        };
        let entries = store
            .sqlite
            .prepare(sql)
            .and_then(|mut query| {
                query
                    .query_map([session], |r| {
                        let sequence: Option<(u64, String)> = if second {
                            Some((r.get(2)?, r.get(3)?))
                        } else {
                            None
                        };
                        Ok(Entry {
                            id: r.get(0)?,
                            at: r.get(1)?,
                            said: sequence.as_ref().is_none_or(|(_, kind)| {
                                matches!(kind.as_str(), "user" | "assistant")
                            }),
                            sequence,
                        })
                    })?
                    .collect()
            })
            .map_err(db_err)?;
        store.check().map_err(|_| {
            invalid("OpenCode wrote to its database while Ruca read it. Try again in a moment.")
        })?;
        return Ok(entries);
    }
    #[derive(Deserialize)]
    struct Event {
        id: String,
        r#type: String,
        timestamp: String,
    }
    let log = home
        .join("session-state")
        .join(session)
        .join("events.jsonl");
    let mut entries = Vec::new();
    lines(BufReader::new(File::open(log)?), |line| {
        if let Ok(event) = serde_json::from_slice::<Event>(line)
            && let Some(at) = moment(&event.timestamp)
        {
            entries.push(Entry {
                id: event.id,
                at,
                said: event.r#type == "user.message",
                sequence: None,
            });
        }
        Ok(())
    })?;
    Ok(entries)
}

/// What stands before the message that was sent at `sent` in the session, also of what the user
/// did there in a terminal. The agent of the turn started only after that. `since`: when the
/// message before it was sent, if that one reached the agent.
pub(super) fn before(
    agent: Provider,
    home: &Path,
    session: &str,
    since: Option<u64>,
    sent: u64,
) -> io::Result<Before> {
    let entries = entries(agent, home, session)?;
    // Both programs can take messages out of a session themselves.
    if let Some(since) = since
        && !(entries.iter()).any(|entry| entry.said && (since..sent).contains(&entry.at))
    {
        return Ok(Before::Unknown);
    }
    let last = entries.iter().rposition(|entry| entry.at < sent);
    Ok(match last {
        Some(last) if entries[..=last].iter().any(|entry| entry.said) => Before::At(Point {
            thread: session.to_owned(),
            message: entries[last].id.clone(),
            home: home.to_owned(),
        }),
        _ if entries.is_empty() => Before::Unknown,
        _ => Before::Start,
    })
}

/// All of the session, and where in it the place is.
fn place(agent: Provider, point: &Point) -> io::Result<(Vec<Entry>, usize)> {
    let entries = match entries(agent, &point.home, &point.thread) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(gone(agent)),
        entries => entries?,
    };
    let at = entries.iter().position(|entry| entry.id == point.message);
    let at = at.ok_or_else(|| gone(agent))?;
    Ok((entries, at))
}

/// A summary made since does no harm: a fork from before it has all that it is of.
pub(super) fn check_session(agent: Provider, point: &Point) -> io::Result<()> {
    place(agent, point).map(drop)
}

pub(super) fn check_version(
    agent: Provider,
    program: &Agent,
    point: &Point,
) -> io::Result<copilot::Version> {
    let version = copilot::ask_version(&mut program.command())?;
    if agent != Provider::OpenCode {
        return version
            .filter(|v| *v >= copilot::FORKS)
            .ok_or_else(|| invalid(copilot::CANT_FORK));
    }
    let version = version.filter(|v| *v >= (1,4,0) && v.0 <= 2)
        .ok_or_else(|| invalid("To go back in an OpenCode chat, Ruca needs OpenCode 1.4.0 or later in version 1, or OpenCode 2."))?;
    let store = Database::open(&point.home).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            gone(agent)
        } else {
            e
        }
    })?;
    let second = store.second(&point.thread).map_err(db_err)?;
    store.check()?;
    if second != (version.0 == 2) {
        return Err(invalid(
            "This session is in a different version of OpenCode’s history. Open it in the installed version first, then try again.",
        ));
    }
    Ok(version)
}

impl Chats {
    /// Makes sure that what the chat has from before the turn is older than the turn, and the rest
    /// not. Otherwise its time leads to a wrong place.
    pub(super) fn check_clock(
        &self,
        agent: Provider,
        chat: &str,
        turn: u64,
        sent: u64,
    ) -> io::Result<()> {
        let sql = "SELECT EXISTS(SELECT 1 FROM turns WHERE chat=?1 AND (number<?2 AND max(created,coalesce(finished,created))>?3
            OR number>=?2 AND min(created,coalesce(finished,created))<?3))";
        let back: bool = self
            .db
            .query_row(sql, params![chat, turn, sent], |r| r.get(0))
            .map_err(db_err)?;
        if back {
            return Err(invalid(&format!(
                "This computer's clock was set back during this chat, so Ruca can't tell where in {agent:?}'s own record this message is. Choose another message, or start a new chat."
            )));
        }
        Ok(())
    }

    /// When the message before a turn was sent, if it reached the agent. Copilot keeps none for one
    /// of its commands, such as `/compact`.
    pub(super) fn reached_before(&self, chat: &str, turn: u64) -> io::Result<Option<u64>> {
        self.db
            .query_row(
                "SELECT created FROM turns JOIN chat_turn_ends USING(session) WHERE number=
                    (SELECT max(number) FROM turns WHERE chat=? AND number<?)
                    AND ltrim(prompt) NOT LIKE '/%'",
                params![chat, turn],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)
    }

    /// Makes the fork that the chat waits for, and gives it to the chat. Its turn then goes on
    /// with it as with any session.
    pub(in crate::chat) fn session_fork(
        &self,
        chat: &Conversation,
        program: &Agent,
    ) -> io::Result<Option<String>> {
        let agent = chat.provider;
        let Some((thread, message)) = self.pending_fork(chat.id)? else {
            return Ok(None);
        };
        let home = match self.thread_home(&thread)? {
            None => home(agent, &program.command(), &chat.cwd),
            home => home,
        };
        let point = Point {
            thread,
            message,
            home: home.ok_or_else(|| gone(agent))?,
        };
        // An earlier Copilot would empty the session it forks.
        let version = check_version(agent, program, &point)?;
        let (all, at) = place(agent, &point)?;
        let until = all.get(at + 1).map(|entry| &*entry.id);
        let fork = match agent {
            Provider::OpenCode if version.0 == 2 => opencode::fork(
                program,
                &chat.cwd,
                &point.thread,
                &point.message,
                until,
                version,
            ),
            Provider::OpenCode => opencode_server::fork(program, &point.thread, until),
            _ => copilot::fork(program, &point.thread, until),
        };
        let fork = fork.map_err(|e| unforked(agent, &e))?;
        // OpenCode copies all of a session if it does not find the place, and either can have got
        // more meanwhile.
        let said = |entries: &[Entry]| entries.iter().filter(|entry| entry.said).count();
        let copied = entries(agent, &point.home, &fork).unwrap_or_default();
        let original = &all[..=at];
        let mismatch = agent == Provider::OpenCode
            && version.0 == 2
            && (original.len() != copied.len()
                || original.iter().zip(&copied).any(|(a, b)| {
                    a.sequence.is_none() || a.sequence != b.sequence || a.at != b.at
                }));
        if fork == point.thread || mismatch || said(&copied) != said(original) {
            return Err(invalid(&format!(
                "{agent:?}'s copy of its conversation does not end where it should, so nothing was sent. Send this message again to retry."
            )));
        }
        self.db
            .execute(
                "UPDATE chats SET thread=? WHERE id=?",
                params![fork, chat.id.to_string()],
            )
            .map_err(db_err)?;
        Ok(Some(fork))
    }

    /// Keeps that the agent answers the message of this turn, and in which of its sessions. The
    /// place in that is found by the time.
    pub(in crate::chat) fn session_reached(
        &self,
        turn: Uuid,
        session: &str,
        home: &Path,
    ) -> io::Result<()> {
        self.keep_end(turn, session, "", home)
    }
}

#[cfg(test)]
mod tests;
