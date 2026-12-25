//! Any file with a message, as in Orca: the chat keeps it as an attachment, a private copy of it
//! stands on the disk, and the message ends with a line for the agent that says where. The agent
//! opens the copy with its own tools, in later turns too, so it stays as long as the attachment.

use super::{Chats, Command, Provider, Uuid, attachments, db_err, invalid};
use crate::private;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env, fs,
    io::{self, Write},
    path::Path,
};

/// In the profile, with a folder for each chat and in that one for each attachment.
pub(super) const DIRECTORY: &str = "chat-files";
pub(super) const START: &str = "[Ruca file \"";
const AT: &str = "): the user attached it, and a copy is at `";
const END: &str = "`. Open it with your own tools.]";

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

/// `given` as the copy is called: it cannot end its quotes in the line above.
pub fn name(given: &str) -> String {
    given.trim().replace(['"', '`'], "_")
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

/// OpenCode's permission to open what is outside its workspace, for `folder` only. It goes over
/// the `own` rules the user has in that variable.
fn open_code(own: &str, folder: &str) -> Option<String> {
    let mut rules: Value = match own.trim() {
        "" => json!({}),
        own => serde_json::from_str(own).ok()?,
    };
    // The last rule that fits decides. Under its plain name this would take the place of the
    // user's own rule for every other folder, so the name is a pattern that only it fits.
    const KEY: &str = "external_director?";
    rules.as_object_mut()?.remove(KEY);
    let rules = rules.to_string();
    let rules = rules.strip_suffix('}')?;
    let comma = if rules == "{" { "" } else { "," };
    let folder = json!({format!("{folder}/*"): "allow"});
    Some(format!("{rules}{comma}\"{KEY}\":{folder}}}"))
}

impl Chats {
    /// The bytes that all chats together can still store.
    pub fn attachment_room(&self) -> io::Result<u64> {
        Ok(attachments::free(&self.db)?.0)
    }

    /// Lays the copy of a stored attachment for the chat's agent.
    pub fn lay_file(&self, chat: Uuid, id: Uuid) -> io::Result<Attached> {
        let root = &self.store.root;
        let folder = folder(root, chat).ok_or_else(|| {
            invalid(
                "The path of Ruca's folder has a character that agents' options can't name, so no file can be attached.",
            )
        })?;
        self.tidy_files();
        let (item, bytes) = self.verified_attachment(chat, id, attachments::MAX_BYTES)?;
        let mut place = root.join(DIRECTORY);
        private::directory(&place)?;
        for part in [chat, id] {
            place.push(part.to_string());
            private::directory(&place)?;
        }
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(place.join(&item.name))?.write_all(&bytes)?;
        let kind = Path::new(&item.name).extension().and_then(|e| e.to_str());
        let kind = kind.filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()));
        let kind = kind.map_or("file".to_owned(), str::to_ascii_uppercase);
        let separator = std::path::MAIN_SEPARATOR;
        Ok(Attached {
            about: format!("{kind}, {}", size(item.size)),
            path: format!("{folder}{separator}{id}{separator}{}", item.name),
            name: item.name,
            id,
        })
    }

    /// Removes the copies whose attachment is gone. One that cannot be removed now, such as an
    /// open one on Windows, goes the next time.
    pub(super) fn tidy_files(&self) {
        let list = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten();
        let chats: Vec<_> = list(&self.store.root.join(DIRECTORY)).collect();
        // Listed before the attachments are: a copy is laid only after its attachment is stored.
        let copies: Vec<_> = chats.iter().flat_map(|chat| list(&chat.path())).collect();
        if copies.is_empty() && chats.is_empty() {
            return;
        }
        let stored = || -> io::Result<HashSet<String>> {
            let mut ids = self
                .db
                .prepare("SELECT id FROM chat_attachments")
                .map_err(db_err)?;
            let ids = ids.query_map([], |r| r.get(0)).map_err(db_err)?;
            ids.collect::<rusqlite::Result<_>>().map_err(db_err)
        };
        let Ok(stored) = stored() else { return };
        for copy in copies {
            let kept = copy
                .file_name()
                .to_str()
                .is_some_and(|id| stored.contains(id));
            if !kept {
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
    /// user's own rules say otherwise.
    pub(super) fn grant_files(&self, cmd: &mut Command, agent: Provider, chat: Uuid) {
        let Some(mut folder) = folder(&self.store.root, chat) else {
            return;
        };
        let has_files = Path::new(&folder).is_dir();
        match agent {
            // A message with the chat's first file can still be sent into this turn.
            Provider::Claude => {
                if cfg!(windows) {
                    folder = format!("/{}", folder.replace(':', "").replace('\\', "/"));
                }
                cmd.arg("--allowedTools").arg(format!("Read(/{folder}/**)"));
            }
            Provider::Gemini if has_files => {
                cmd.args(["--include-directories", &folder]);
            }
            Provider::Copilot if has_files => {
                cmd.args(["--add-dir", &folder]);
            }
            Provider::OpenCode if has_files => {
                const RULES: &str = "OPENCODE_PERMISSION";
                let own = env::var(RULES).unwrap_or_default();
                if let Some(rules) = open_code(&own, &folder) {
                    cmd.env(RULES, rules);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
