//! All of what a tool printed, where that is long. A turn's steps are written with each event and
//! read with each look at the chat, so they hold the start only. The rest is kept beside them in
//! the same private database, and read when somebody opens it.
//!
//! It is kept as the agent reported it, not looked up in the agent's own session file later: each
//! agent writes another format, and removes its files after some time. Claude and OpenCode report
//! only a part of a long output and put all of it into a file, which is read as the tool ends.
use super::{
    Chats, Connection, OptionalExtension, Provider, Uuid, attachments, db_err, images, invalid,
    params, rewind, steps,
    steps::Step,
    subagents::{self, find},
};
use rusqlite::{Transaction, TransactionBehavior};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    iter::Peekable,
    path::{Path, PathBuf},
    process::Command,
    str::Chars,
};

/// The most that is kept of one output: its start and, where an error stands, more of its end.
/// The longest that Codex reports, 1 MiB, is kept whole.
const START: usize = 512 * 1024;
const END: usize = 1536 * 1024;
/// The most that is kept of all outputs together. Beyond it the oldest go.
const TOTAL: usize = 256 * 1024 * 1024;

/// `chat_tool_outputs`: the long outputs of a turn's steps, by the step's id.
/// `chat_fork_outputs`: a turn that a fork has from another chat, and the turn whose outputs it
/// shows. They are kept once, until both turns are gone. An earlier Ruca does not know the tables,
/// but removes the rows with their turn all the same.
pub(super) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_tool_outputs(
            session TEXT NOT NULL,step TEXT NOT NULL,bytes INTEGER NOT NULL,
            left_out INTEGER NOT NULL,first TEXT NOT NULL,last TEXT NOT NULL,
            PRIMARY KEY(session,step));
         CREATE INDEX IF NOT EXISTS chat_tool_output_bytes ON chat_tool_outputs(bytes);
         CREATE TABLE IF NOT EXISTS chat_fork_outputs(session TEXT PRIMARY KEY,origin TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS chat_fork_output_origin ON chat_fork_outputs(origin);
         CREATE TRIGGER IF NOT EXISTS drop_chat_tool_outputs AFTER DELETE ON turns
         BEGIN
            DELETE FROM chat_tool_outputs WHERE session=coalesce(
                    (SELECT origin FROM chat_fork_outputs WHERE session=OLD.session),OLD.session)
                AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session=chat_tool_outputs.session)
                AND NOT EXISTS(SELECT 1 FROM chat_fork_outputs f
                    WHERE f.origin=chat_tool_outputs.session AND f.session!=OLD.session);
            DELETE FROM chat_fork_outputs WHERE session=OLD.session;
         END;",
    )
    .map_err(db_err)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub start: String,
    /// What came last, if not all could be kept.
    pub end: String,
    /// The bytes between the two.
    pub left_out: u64,
}

impl Output {
    fn of(text: &str) -> Self {
        if text.len() <= START + END {
            return Self {
                start: text.to_owned(),
                ..Self::default()
            };
        }
        let start = text.floor_char_boundary(START);
        let end = text.ceil_char_boundary(text.len() - END);
        Self {
            start: text[..start].to_owned(),
            end: text[end..].to_owned(),
            left_out: (end - start) as u64,
        }
    }

    fn read(path: &Path) -> io::Result<Self> {
        let mut options = File::options();
        options.read(true);
        // Something else can have taken the file's place: a link, or a pipe that nobody writes to.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_NOFOLLOW | libc::O_NONBLOCK,
        );
        let mut file = options.open(path)?;
        let about = file.metadata()?;
        if !about.is_file() {
            return Err(invalid("The output is not in a file"));
        }
        let length = about.len();
        let mut part = |from: u64, most: usize| -> io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            file.seek(SeekFrom::Start(from))?;
            file.by_ref().take(most as u64).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        if length <= (START + END) as u64 {
            let all = part(0, START + END)?;
            let text = plain(&String::from_utf8_lossy(&all));
            return Ok(Self::of(text.trim_end()));
        }
        // What is left of a character that was cut apart stands for nothing.
        let cut = '\u{fffd}';
        let (start, end) = (part(0, START)?, part(length - END as u64, END)?);
        let (start, end) = (
            String::from_utf8_lossy(&start),
            String::from_utf8_lossy(&end),
        );
        let mut start = plain(start.trim_end_matches(cut));
        let end = plain(end.trim_start_matches(cut));
        // What is no text takes more room than its bytes did.
        start.truncate(start.floor_char_boundary(START));
        let from = end.ceil_char_boundary(end.len().saturating_sub(END));
        Ok(Self {
            start,
            end: end[from..].trim_end().to_owned(),
            left_out: length - (START + END) as u64,
        })
    }
}

/// The text without what only a terminal acts on: escape sequences and control characters.
pub fn plain(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => plain.push('\n'),
            '\u{1b}' => escape(&mut chars),
            '\n' | '\t' => plain.push(c),
            c if c.is_control() => {}
            c => plain.push(c),
        }
    }
    plain
}

/// Passes over what follows an escape character. A sequence that never ends takes its line at most.
fn escape(chars: &mut Peekable<Chars>) {
    while chars.next_if(|c| matches!(c, ' '..='/')).is_some() {}
    match chars.next_if(|c| matches!(c, '0'..='~')) {
        Some('[') => {
            while chars.next_if(|c| matches!(c, ' '..='?')).is_some() {}
            chars.next_if(|c| matches!(c, '@'..='~'));
        }
        // A title or an address. It ends with a bell or another escape.
        Some(']' | 'P' | 'X' | '^' | '_') => {
            let ends = |c: &char| matches!(c, '\n' | '\u{7}' | '\u{1b}');
            while chars.next_if(|c| !ends(c)).is_some() {}
        }
        _ => {}
    }
}

/// What a tool printed: the start for the turn's steps, and all of it if that is longer.
pub(super) fn printed(text: &str) -> (Option<String>, Option<Output>) {
    let text = plain(text);
    let start = steps::output(&text);
    let long = start.as_deref().is_some_and(steps::cut);
    (start, long.then(|| Output::of(text.trim_end())))
}

/// The folder of the agent started by `cmd` in which it puts long outputs, if it does that.
pub(super) fn folder(provider: Provider, cmd: &Command, cwd: &Path) -> Option<PathBuf> {
    match provider {
        Provider::Claude => Some(rewind::claude_home(cmd, cwd)?.join("projects")),
        Provider::OpenCode => {
            let data = rewind::folder(cmd, cwd, "XDG_DATA_HOME", ".local/share")?;
            Some(data.join("opencode/tool-output"))
        }
        _ => None,
    }
}

/// Takes all of an output from the file its agent put it in, below `folder`. Reports whether a
/// step changed.
pub(super) fn saved(
    steps: &mut [Step],
    provider: Provider,
    event: &Value,
    folder: Option<&Path>,
) -> bool {
    let Some(folder) = folder else {
        return false;
    };
    let event = match event["type"].as_str() {
        Some(subagents::INSIDE) => &event["event"],
        _ => event,
    };
    let part = &event["part"];
    let (ids, path): (Vec<&Value>, Option<&str>) = match (provider, event["type"].as_str()) {
        (Provider::Claude, Some("user")) => {
            let blocks = event["message"]["content"].as_array().into_iter().flatten();
            (blocks.map(|block| &block["tool_use_id"]).collect(), None)
        }
        (Provider::OpenCode, Some("tool_use")) => {
            let ids = [&part["callID"], &part["id"]];
            let told = &part["state"]["metadata"];
            // OpenCode 2 has the tool's own metadata one level further in.
            let path = told["outputPath"].as_str();
            let path = path.or(told["metadata"]["outputPath"].as_str());
            let id = ids.into_iter().find(|id| id.is_string());
            (id.into_iter().collect(), Some(path.unwrap_or("")))
        }
        _ => (vec![], None),
    };
    let mut changed = false;
    for id in ids {
        let step = find(steps, id.as_str().unwrap_or(""), 0).map(|(step, _)| step);
        let Some((step, said)) = step.and_then(|step| {
            let said = step.output.clone()?;
            Some((step, said))
        }) else {
            continue;
        };
        let path = path.or_else(|| claude_s(&said)).unwrap_or("");
        let own = own_file(path, provider, &event["session_id"], folder);
        if let Some(mut all) = own.and_then(|path| Output::read(&path).ok()) {
            // OpenCode says behind it why it ended the command. The file does not have that.
            let told = step.all.as_ref().map_or(&*said, |told| &*told.start);
            let why = told.rfind("\n\n<shell_metadata>\n");
            if let Some(why) = why.filter(|_| told.ends_with("</shell_metadata>")) {
                let last = match all.left_out {
                    0 => &mut all.start,
                    _ => &mut all.end,
                };
                last.push_str(&told[why..]);
            }
            // The start alone can be blank, of a file that begins with what is no text.
            step.output = steps::output(&all.start).or(Some(said));
            let long = all.left_out > 0 || step.output.as_deref().is_some_and(steps::cut);
            step.all = long.then_some(all);
            changed = true;
        }
    }
    changed
}

/// The file in which Claude says that it put an output: its own words for a command, and those for
/// an MCP server's tool.
fn claude_s(reported: &str) -> Option<&str> {
    let (_, path) = if reported.starts_with("<persisted-output>\n") {
        reported.split_once("Full output saved to: ")?
    } else {
        let result = reported.strip_prefix("Error: result (")?;
        result.split_once("Output has been saved to ")?
    };
    path.lines().next().map(|path| path.trim_end_matches('.'))
}

/// The file at `path`, if it is one of the agent's long outputs in `folder`. What a tool printed,
/// and what an MCP server told, could name any file. So nothing is touched before its name is
/// checked: on Windows a mere look at a path of another computer signs in there.
fn own_file(path: &str, provider: Provider, session: &Value, folder: &Path) -> Option<PathBuf> {
    let within = |path: &Path, folder: &Path| {
        let names = path.strip_prefix(folder).ok()?.iter();
        let names: Option<Vec<_>> = names.map(|name| name.to_str()).collect();
        match (provider, names?.as_slice()) {
            (Provider::Claude, [_, of, .., "tool-results", _]) => *session == **of,
            (Provider::OpenCode, [name]) => name.starts_with("tool_"),
            _ => false,
        }
        .then_some(())
    };
    let path = Path::new(path);
    within(path, folder)?;
    let path = path.canonicalize().ok()?;
    within(&path, &folder.canonicalize().ok()?)?;
    Some(path)
}

/// Keeps the long outputs of a turn. One that cannot be kept costs the turn nothing: its step
/// has the start, and does not say that there is more.
pub(super) fn keep(db: &Connection, turn: Uuid, steps: &mut [Step]) {
    for step in steps {
        if let Some(agent) = &mut step.agent {
            keep(db, turn, &mut agent.steps);
        }
        if let Some(all) = step.all.take() {
            let id = step.id.get_or_insert_with(|| Uuid::new_v4().to_string());
            step.whole = store(db, turn, id, &all, TOTAL).is_ok();
        }
    }
}

fn store(db: &Connection, turn: Uuid, step: &str, all: &Output, total: usize) -> io::Result<()> {
    let bytes = all.start.len() + all.end.len();
    let begin = || Transaction::new_unchecked(db, TransactionBehavior::Immediate);
    let tx = crate::outlast(begin)?;
    if attachments::free(&tx)? < bytes as u64 + images::LEFT_FREE {
        return Err(invalid("The disk is nearly full"));
    }
    tx.execute(
        "INSERT OR REPLACE INTO chat_tool_outputs(session,step,bytes,left_out,first,last)
         VALUES(?,?,?,?,?,?)",
        params![
            turn.to_string(),
            step,
            bytes,
            all.left_out,
            all.start,
            all.end
        ],
    )
    .map_err(db_err)?;
    let sum = "SELECT sum(bytes) FROM chat_tool_outputs";
    let held = || {
        tx.query_row(sum, [], |r| r.get::<_, usize>(0))
            .map_err(db_err)
    };
    if held()? > total {
        rewind::make_room(&tx)?;
    }
    if held()? > total {
        // An eighth more than has to go, so that not each output that follows removes another.
        tx.execute(
            "DELETE FROM chat_tool_outputs WHERE rowid IN (SELECT id FROM
                (SELECT rowid id,sum(bytes) OVER (ORDER BY rowid DESC) held FROM chat_tool_outputs)
             WHERE held>?)",
            [total / 8 * 7],
        )
        .map_err(db_err)?;
    }
    tx.commit().map_err(db_err)
}

/// Has `copy`, a turn that a fork takes along, show the outputs of `turn`.
pub(super) fn share(tx: &Connection, copy: &str, turn: &str) -> io::Result<()> {
    tx.execute(
        "INSERT INTO chat_fork_outputs(session,origin)
         SELECT DISTINCT ?1,session FROM chat_tool_outputs WHERE session=
            coalesce((SELECT origin FROM chat_fork_outputs WHERE session=?2),?2)",
        [copy, turn],
    )
    .map_err(db_err)
    .map(drop)
}

impl Chats {
    /// All that is kept of what the tool of a step printed. None once newer outputs took its room.
    pub fn tool_output(&self, turn: Uuid, step: &str) -> io::Result<Option<Output>> {
        self.db
            .query_row(
                "SELECT first,last,left_out FROM chat_tool_outputs WHERE step=?2 AND session=
                    coalesce((SELECT origin FROM chat_fork_outputs WHERE session=?1),?1)",
                [&turn.to_string(), step],
                |r| {
                    Ok(Output {
                        start: r.get(0)?,
                        end: r.get(1)?,
                        left_out: r.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)
    }
}

#[cfg(test)]
mod tests;
