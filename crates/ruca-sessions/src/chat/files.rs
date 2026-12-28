//! Any file with a message, as in Orca: the chat keeps it as an attachment, a private copy of it
//! stands on the disk, and the message ends with a line for the agent that says where. The agent
//! opens the copy with its own tools, in later turns too, so it stays as long as the attachment.

use super::{Chats, Command, Provider, Uuid, attachments, db_err, invalid, now};
use crate::private;
use rusqlite::{Transaction, TransactionBehavior, params};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsStr,
    fs,
    io::{self, Write},
    path::Path,
};

/// In the profile, with a folder for each chat and in that one for each attachment.
pub(super) const DIRECTORY: &str = "chat-files";
pub(super) const START: &str = "[Ruca file \"";
const AT: &str = "): the user attached it, and a copy is at `";
const END: &str = "`. Open it with your own tools.]";
/// The most files one message has.
pub const MAX: usize = 16;

/// A file that a message has for its agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attached {
    pub name: String,
    /// Its type and size.
    pub about: String,
    pub path: String,
    pub id: Uuid,
}

impl Attached {
    fn note(&self) -> String {
        format!(
            "{START}{}\" ({}{AT}{}{END}",
            self.name, self.about, self.path
        )
    }

    fn parse(line: &str) -> Option<Self> {
        let line = line.strip_prefix(START)?.strip_suffix(END)?;
        let (head, path) = line.split_once(AT)?;
        let (name, about) = head.rsplit_once("\" (")?;
        let mut parts = path.rsplit(['/', '\\']);
        let named = parts.next() == Some(name);
        let id = parts.next()?.parse().ok()?;
        let _chat: Uuid = parts.next()?.parse().ok()?;
        (named && parts.next() == Some(DIRECTORY)).then(|| Self {
            name: name.to_owned(),
            about: about.to_owned(),
            path: path.to_owned(),
            id,
        })
    }
}

pub fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / f64::from(1 << 20)),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.),
        b => format!("{b} B"),
    }
}

/// `given` as the copy is called: it can end neither its quotes nor the line above, and neither
/// turns the text around it nor hides some of its own.
pub fn name(given: &str) -> String {
    let odd = |c: char| {
        c.is_control()
            || matches!(c, '"' | '`' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            | '\u{E0000}'..='\u{E007F}')
    };
    given.trim().replace(odd, "_")
}

/// The end of a message with `files`, after all else: nothing for none.
pub fn notes(files: &[Attached]) -> String {
    let lines: Vec<_> = files.iter().map(Attached::note).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("\n\n{}", lines.join("\n"))
}

/// A message without those lines, and the files they are about.
pub fn split(text: &str) -> (&str, Vec<Attached>) {
    // A message can be nothing but its files.
    let (body, last) = text.rsplit_once("\n\n").unwrap_or(("", text));
    let files: Option<Vec<_>> = last.lines().map(Attached::parse).collect();
    match files {
        Some(files) if !files.is_empty() => (body, files),
        _ => (text, vec![]),
    }
}

/// What stands for a message that has no words.
pub fn names(text: &str) -> String {
    listed(&split(text).1)
}

pub(super) fn listed(files: &[Attached]) -> String {
    let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
    names.join(", ")
}

/// The name of the first file, also where the message is cut after it.
pub(super) fn first_name(text: &str) -> Option<&str> {
    text.split_once(START)?.1.split('"').next()
}

/// The chat's folder as an agent's options can name it. Several of them take a pattern or a list,
/// and what these signs mean there cannot be taken from them everywhere.
fn folder(root: &Path, chat: Uuid) -> Option<String> {
    let root = ruca_workspace::simplified_path(root);
    let folder = root.join(DIRECTORY).join(chat.to_string());
    let folder = folder.into_os_string().into_string().ok()?;
    let plain = |c: char| !c.is_control() && !"\"`*?[]{}()!,".contains(c);
    folder.chars().all(plain).then_some(folder)
}

/// What was stored before then and has no message gets none any more.
fn day_ago() -> u64 {
    now().saturating_sub(24 * 3600 * 1000)
}

fn nameable(root: &Path, chat: Uuid) -> io::Result<String> {
    folder(root, chat).ok_or_else(|| {
        invalid(
            "The path of Ruca's folder has a character that agents' options can't name, so no file can be attached.",
        )
    })
}

/// Whether the user's own rules in OpenCode's `config` keep it from what is outside a workspace, or
/// have it ask first. Ours would come after them, and the last rule that fits decides.
fn restricted(config: &Value) -> bool {
    let allows = |rule: &Value| match rule {
        Value::Object(places) => places.values().all(|rule| rule == "allow"),
        rule => rule == "allow",
    };
    match &config["permission"] {
        Value::Null => false,
        Value::Object(rules) => rules.iter().any(|(name, rule)| {
            let fixed = name.split(['*', '?']).next().unwrap_or_default();
            "external_directory".starts_with(fixed) && !allows(rule)
        }),
        rule => !allows(rule),
    }
}

/// OpenCode's permission to open what is outside its workspace, for `folder` only, after the `own`
/// rules the user has in that variable. Those stay as they are written: their order counts.
fn open_code(own: &str, folder: &str) -> Option<String> {
    // Under its plain name this would take the place of the user's rule in a settings file for
    // every other folder, so the name is a pattern that only it fits.
    const KEY: &str = "external_director?";
    let own = match own.trim() {
        "" => "{}",
        own => own,
    };
    let rules: Map<String, Value> = serde_json::from_str(own).ok()?;
    if rules.contains_key(KEY) {
        return None;
    }
    let comma = if rules.is_empty() { "" } else { "," };
    let folder = json!({format!("{folder}/*"): "allow"});
    let own = own.strip_suffix('}')?;
    Some(format!("{own}{comma}\"{KEY}\":{folder}}}"))
}

impl Chats {
    /// The bytes of files that there is still room for, or why no file can have a copy.
    pub fn attachment_room(&self) -> io::Result<u64> {
        nameable(&self.store.root, Uuid::nil())?;
        // The attachment and its copy.
        Ok(attachments::free(&self.db)? / 2)
    }

    /// Lays the copy of a stored attachment for the chat's agent.
    pub fn lay_file(&self, chat: Uuid, id: Uuid) -> io::Result<Attached> {
        self.tidy_files();
        self.lay(chat, id)
    }

    /// The message `text` with the files `ids`, which the user stored in the chat before. They stay
    /// there when the message can't be sent, and so do their copies.
    pub fn with_stored_files(&self, chat: Uuid, text: &str, ids: &[Uuid]) -> io::Result<String> {
        if ids.is_empty() {
            return Ok(text.to_owned());
        }
        if text.len() > super::PROMPT_LIMIT {
            return Err(invalid("send a nonempty prompt up to 128 KiB"));
        }
        if ids.len() > MAX || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            return Err(invalid("Choose up to 16 different files"));
        }
        let mut size = 0;
        for id in ids {
            let item = attachments::get(&self.db, chat, *id)?;
            if !item.ready {
                return Err(invalid("Commit the upload before you send its file"));
            }
            size += item.size;
        }
        if size > attachments::free(&self.db)? {
            return Err(invalid(
                "The disk is nearly full, so the files were not copied. Free up disk space, then try again.",
            ));
        }
        for id in ids {
            self.attachment_drafted(chat, *id)?;
        }
        let files = ids.iter().map(|id| self.lay_file(chat, *id));
        Ok(text.to_owned() + &notes(&files.collect::<io::Result<Vec<_>>>()?))
    }

    /// The copy is there whole or not at all, and takes the place of one laid before.
    pub(super) fn lay(&self, chat: Uuid, id: Uuid) -> io::Result<Attached> {
        let root = &self.store.root;
        let folder = nameable(root, chat)?;
        let (item, bytes) = self.verified_attachment(chat, id, attachments::MAX_BYTES)?;
        // Other programs store under names of their own.
        let name = name(&item.name);
        let of_chat = root.join(DIRECTORY).join(chat.to_string());
        let place = of_chat.join(id.to_string());
        let make = || {
            private::directory(&root.join(DIRECTORY))?;
            private::directory(&of_chat)?;
            private::directory(&place)
        };
        match make() {
            // Another window's `tidy_files` can take the chat's folder while it is empty.
            Err(error) if error.kind() == io::ErrorKind::NotFound => make()?,
            made => made?,
        }
        // Only the user can read it from the start.
        let mut copy = tempfile::NamedTempFile::new_in(&place)?;
        copy.write_all(&bytes)?;
        copy.persist(place.join(&name))?;
        let kind = Path::new(&name).extension().and_then(|e| e.to_str());
        let kind = kind.filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()));
        let kind = kind.map_or("file".to_owned(), str::to_ascii_uppercase);
        let separator = std::path::MAIN_SEPARATOR;
        Ok(Attached {
            about: format!("{kind}, {}", size(item.size)),
            path: format!("{folder}{separator}{id}{separator}{name}"),
            name,
            id,
        })
    }

    /// Says whether it is gone. What a draft took in is not, nor what is about to be sent.
    fn forget_unsent(&self, chat: &str, id: &str) -> io::Result<bool> {
        let parse = |id: &str| Uuid::parse_str(id).map_err(io::Error::other);
        let (chat, id) = (parse(chat)?, parse(id)?);
        // Most were sent, and to find that out nobody else has to wait.
        if attachments::in_use(&self.db, chat, id, true)? {
            return Ok(false);
        }
        let tx =
            Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate).map_err(db_err)?;
        let kept = "SELECT EXISTS(SELECT 1 FROM chat_attachments a
            LEFT JOIN chat_unsent_files u ON u.id=a.id
            WHERE a.id=? AND (a.updated>=? OR u.drafted))";
        let kept: bool = tx
            .query_row(kept, params![id.to_string(), day_ago()], |r| r.get(0))
            .map_err(db_err)?;
        let gone = !kept && attachments::forget(&tx, chat, id, true)?;
        tx.commit().map_err(db_err)?;
        Ok(gone)
    }

    /// Removes what was stored for a message that never came, as Ruca ended before it sent it.
    /// What else is stored without a message, such as with `ruca-session attachment`, waits for one.
    pub fn tidy_unsent_files(&self) -> io::Result<()> {
        let unsent = self
            .db
            .prepare_cached(
                "SELECT a.chat,a.id FROM chat_unsent_files u JOIN chat_attachments a ON a.id=u.id
                 WHERE a.updated<? AND NOT u.drafted",
            )
            .and_then(|mut q| {
                q.query_map([day_ago()], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<(String, String)>>>()
            })
            .map_err(db_err)?;
        let mut tidy = false;
        for (chat, id) in unsent {
            match self.forget_unsent(&chat, &id) {
                Ok(true) => tidy = true,
                // It was sent.
                Ok(false) => {
                    let sql = "DELETE FROM chat_unsent_files WHERE id=? AND NOT drafted";
                    self.db.execute(sql, [id]).map_err(db_err)?;
                }
                // The next pass tries again, and this one goes on with the others.
                Err(_) => {}
            }
        }
        if tidy {
            self.tidy_files();
        }
        Ok(())
    }

    /// Removes the copies whose attachment is gone, and with their attachment those that no message
    /// has. One that cannot be removed now, such as an open one on Windows, goes the next time.
    pub(super) fn tidy_files(&self) {
        let list = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten();
        let root = self.store.root.join(DIRECTORY);
        // Behind a link are folders of somebody else.
        if !root.symlink_metadata().is_ok_and(|root| root.is_dir()) {
            return;
        }
        let own = |chat: &fs::DirEntry| chat.file_type().is_ok_and(|kind| kind.is_dir());
        let chats: Vec<_> = list(&root).filter(own).collect();
        // Listed before the attachments are: a copy is laid only after its attachment is stored.
        let copies: Vec<_> = chats.iter().flat_map(|chat| list(&chat.path())).collect();
        if copies.is_empty() && chats.is_empty() {
            return;
        }
        let stored = || -> io::Result<HashMap<String, (String, u64)>> {
            let mut rows = self
                .db
                .prepare("SELECT id,chat,updated FROM chat_attachments")
                .map_err(db_err)?;
            let rows = rows
                .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
                .map_err(db_err)?;
            rows.collect::<rusqlite::Result<_>>().map_err(db_err)
        };
        let Ok(stored) = stored() else { return };
        // Read after those: a fork has claimed its files before the old chat can lose them.
        let forks = self
            .db
            .prepare("SELECT from_id FROM chat_fork_files")
            .and_then(|mut q| {
                q.query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<HashSet<String>>>()
            });
        let Ok(forks) = forks else { return };
        let day_ago = day_ago();
        for copy in copies {
            let name = copy.file_name();
            let id = name.to_str().unwrap_or_default();
            let kept = match stored.get(id) {
                // A message is sent right after its files are laid. Without one, Ruca ended first.
                Some((chat, updated)) if *updated < day_ago => {
                    !self.forget_unsent(chat, id).unwrap_or(false)
                }
                stored => stored.is_some(),
            };
            if !kept && !forks.contains(id) {
                let _ = fs::remove_dir_all(copy.path());
            }
        }
        for chat in chats {
            // Only an empty one goes.
            let _ = fs::remove_dir(chat.path());
        }
    }

    /// Lets a turn's agent read the files of its chat, and no other place that it could not read
    /// before. Codex reads everywhere in each of its sandboxes, and so does OpenCode 2 unless the
    /// user's own rules say otherwise. What is added here takes the place of nothing the user set.
    pub(super) fn grant_files(&self, cmd: &mut Command, agent: Provider, chat: Uuid) {
        let Some(folder) = folder(&self.store.root, chat) else {
            return;
        };
        let has_files = Path::new(&folder).is_dir();
        match agent {
            // A message with the chat's first file can still be sent into this turn.
            Provider::Claude => {
                let forked = self.fork_files(chat).unwrap_or_default().into_iter();
                let separator = std::path::MAIN_SEPARATOR;
                let forked = forked.filter_map(|(chat, id)| {
                    let chat = self::folder(&self.store.root, chat.parse().ok()?)?;
                    Some(format!("{chat}{separator}{id}"))
                });
                for mut folder in std::iter::once(folder).chain(forked) {
                    if cfg!(windows) {
                        folder = format!("/{}", folder.replace(':', "").replace('\\', "/"));
                    }
                    cmd.arg("--allowedTools").arg(format!("Read(/{folder}/**)"));
                }
            }
            Provider::Gemini if has_files => {
                cmd.args(["--include-directories", &folder]);
            }
            Provider::Copilot if has_files => {
                cmd.args(["--add-dir", &folder]);
            }
            _ => {}
        }
    }

    /// The same for OpenCode 1, unless the user's own rules are stricter. `config` is what it says
    /// of all its settings together.
    pub(super) fn grant_open_code(
        &self,
        cmd: &mut Command,
        chat: Uuid,
        config: impl FnOnce() -> io::Result<Option<String>>,
    ) {
        const RULES: &str = "OPENCODE_PERMISSION";
        let folder = folder(&self.store.root, chat);
        let Some(folder) = folder.filter(|folder| Path::new(folder).is_dir()) else {
            return;
        };
        // One from the user's shell is set on the command only.
        let own = match cmd.get_envs().find(|(name, _)| *name == RULES) {
            Some((_, own)) => own.map(OsStr::to_owned),
            None => env::var_os(RULES),
        };
        let Ok(own) = own.unwrap_or_default().into_string() else {
            return;
        };
        let config = config().ok().flatten();
        let config = config.and_then(|config| serde_json::from_str(&config).ok());
        if config.is_some_and(|config| !restricted(&config))
            && let Some(rules) = open_code(&own, &folder)
        {
            cmd.env(RULES, rules);
        }
    }
}

#[cfg(test)]
mod tests;
