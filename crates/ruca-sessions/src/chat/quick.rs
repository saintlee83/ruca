//! Versioned terminal command and agent prompt templates. Storing or reading
//! a template is always separate from running a command or starting a turn.
use super::{Chats, OptionalExtension, TransactionBehavior, Uuid, db_err, invalid, params};
use rusqlite::Transaction;
use serde::{Deserialize, Serialize};
use std::io;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Template {
    TerminalCommand {
        id: String,
        label: String,
        command: String,
        append_enter: bool,
    },
    AgentPrompt {
        id: String,
        label: String,
        agent: String,
        prompt: String,
        #[serde(default)]
        append_enter: bool,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Mutation {
    Upsert {
        command: Template,
        revision: Option<Uuid>,
    },
    Delete {
        id: String,
        revision: Uuid,
    },
}
#[derive(Serialize)]
pub struct Entry {
    pub revision: Uuid,
    pub command: Template,
}
#[derive(clap::Subcommand)]
pub enum Action {
    /// List this scope's saved templates and revisions.
    List,
    /// Save a one-line command. Supply the current revision for an edit.
    Terminal {
        id: String,
        #[arg(long)]
        label: String,
        #[arg(long, allow_hyphen_values = true)]
        command: String,
        #[arg(long)]
        append_enter: bool,
        #[arg(long)]
        revision: Option<Uuid>,
    },
    /// Save an unsent prompt for a supported agent.
    Prompt {
        id: String,
        #[arg(long)]
        label: String,
        #[arg(long)]
        agent: String,
        #[arg(long, allow_hyphen_values = true)]
        prompt: String,
        #[arg(long)]
        append_enter: bool,
        #[arg(long)]
        revision: Option<Uuid>,
    },
    /// Remove a template at the reviewed revision.
    Delete {
        id: String,
        #[arg(long)]
        revision: Uuid,
    },
}
impl Action {
    pub fn mutation(self) -> Option<Mutation> {
        match self {
            Self::List => None,
            Self::Terminal {
                id,
                label,
                command,
                append_enter,
                revision,
            } => Some(Mutation::Upsert {
                command: Template::TerminalCommand {
                    id,
                    label,
                    command,
                    append_enter,
                },
                revision,
            }),
            Self::Prompt {
                id,
                label,
                agent,
                prompt,
                append_enter,
                revision,
            } => Some(Mutation::Upsert {
                command: Template::AgentPrompt {
                    id,
                    label,
                    agent,
                    prompt,
                    append_enter,
                },
                revision,
            }),
            Self::Delete { id, revision } => Some(Mutation::Delete { id, revision }),
        }
    }
}
fn key(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-' | b'.' | b':'))
}
fn text(s: &str, limit: usize, multi: bool) -> bool {
    !s.trim().is_empty()
        && s.encode_utf16().count() <= limit
        && s.chars()
            .all(|c| !c.is_control() || multi && matches!(c, '\n' | '\t'))
}
impl Template {
    fn validate(&self) -> io::Result<&str> {
        let (id, label, valid) = match self {
            Self::TerminalCommand {
                id, label, command, ..
            } => (id, label, text(command, 4000, false)),
            Self::AgentPrompt {
                id,
                label,
                agent,
                prompt,
                ..
            } => (
                id,
                label,
                ruca_terminal::agents::supported(agent) && text(prompt, 8192, true),
            ),
        };
        if !key(id) || !text(label, 80, false) || !valid {
            return Err(invalid("Check the command ID, label, text and agent"));
        }
        Ok(id)
    }
}
impl Chats {
    /// A project scope is its catalog registration UUID, never a client path.
    pub fn quick_commands(
        &self,
        registration: Option<Uuid>,
        change: Option<Mutation>,
    ) -> io::Result<Vec<Entry>> {
        let scope = registration.map(|v| v.to_string()).unwrap_or_default();
        let behavior = if change.is_some() {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        };
        let tx = Transaction::new_unchecked(&self.db, behavior).map_err(db_err)?;
        if let Some(change) = change {
            tx.execute_batch("CREATE TABLE IF NOT EXISTS terminal_quick_commands(
                scope TEXT NOT NULL,id TEXT NOT NULL,revision TEXT NOT NULL,definition TEXT NOT NULL,
                PRIMARY KEY(scope,id))").map_err(db_err)?;
            let (id, expected, definition) = match change {
                Mutation::Upsert { command, revision } => (
                    command.validate()?.to_owned(),
                    revision,
                    Some(serde_json::to_string(&command)?),
                ),
                Mutation::Delete { id, revision } if key(&id) => (id, Some(revision), None),
                _ => return Err(invalid("Invalid quick command ID")),
            };
            let saved:Option<(String,String)>=tx.query_row(
                "SELECT revision,definition FROM terminal_quick_commands WHERE scope=? AND id=?",
                params![scope,id],|r|Ok((r.get(0)?,r.get(1)?))
            ).optional().map_err(db_err)?;
            if saved.as_ref().map(|(v, _)| v) != expected.map(|v| v.to_string()).as_ref() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Review the current quick command before changing it",
                ));
            }
            if let Some(contents) = definition {
                if saved.as_ref().is_none_or(|(_, body)| body != &contents) {
                    tx.execute(
                        "INSERT INTO terminal_quick_commands(scope,id,revision,definition) VALUES(?,?,?,?)
                         ON CONFLICT(scope,id) DO UPDATE SET revision=excluded.revision,definition=excluded.definition",
                        params![scope,id,Uuid::new_v4().to_string(),contents]).map_err(db_err)?;
                }
            } else {
                tx.execute(
                    "DELETE FROM terminal_quick_commands WHERE scope=? AND id=?",
                    params![scope, id],
                )
                .map_err(db_err)?;
            }
        } else {
            let present:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='terminal_quick_commands')",[],|r|r.get(0)).map_err(db_err)?;
            if !present {
                return Ok(vec![]);
            }
        }
        let mut entries = Vec::new();
        let mut size = 0;
        {
            let mut stmt=tx.prepare("SELECT revision,id,definition FROM terminal_quick_commands WHERE scope=? ORDER BY rowid LIMIT 65").map_err(db_err)?;
            let mut rows = stmt.query([scope]).map_err(db_err)?;
            while let Some(row) = rows.next().map_err(db_err)? {
                let revision: String = row.get(0).map_err(db_err)?;
                let id: String = row.get(1).map_err(db_err)?;
                let body: String = row.get(2).map_err(db_err)?;
                size += body.len();
                if entries.len() >= 64 || size > 256 * 1024 {
                    return Err(invalid(
                        "Keep at most 64 commands totaling 256 KiB per scope",
                    ));
                }
                let command: Template = serde_json::from_str(&body)?;
                if command.validate()? != id {
                    return Err(invalid("The stored quick command identity changed"));
                }
                entries.push(Entry {
                    revision: revision.parse().map_err(io::Error::other)?,
                    command,
                });
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    #[test]
    fn template_updates_preserve_other_commands_and_require_matching_revisions() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let chats = Store::at(tmp.path())?.chats()?;
        let choose = |id: &str, body: &str, revision| {
            Some(Mutation::Upsert {
                command: Template::TerminalCommand {
                    id: id.into(),
                    label: "Test".into(),
                    command: body.into(),
                    append_enter: false,
                },
                revision,
            })
        };
        let repo = Uuid::new_v4();
        let one = chats.quick_commands(None, choose("check", "cargo check", None))?;
        let old = one[0].revision;
        assert!(chats.quick_commands(Some(repo), None)?.is_empty());
        assert!(
            chats
                .quick_commands(Some(repo), choose("check", "changed", Some(old)))
                .is_err()
        );
        assert!(
            chats
                .quick_commands(None, choose("unsafe", "test\rhidden", None))
                .is_err()
        );
        assert!(
            chats
                .quick_commands(None, choose("check", "replace", None))
                .is_err()
        );
        let two = chats.quick_commands(None, choose("fmt", "cargo fmt --check", None))?;
        assert_eq!(two[0].revision, old);
        let updated =
            chats.quick_commands(None, choose("check", "cargo check --locked", Some(old)))?;
        assert_ne!(updated[0].revision, old);
        assert_eq!(updated[1].revision, two[1].revision);
        let remove = |revision| {
            Some(Mutation::Delete {
                id: "check".to_owned(),
                revision,
            })
        };
        assert!(chats.quick_commands(None, remove(old)).is_err());
        assert_eq!(
            chats
                .quick_commands(None, remove(updated[0].revision))?
                .len(),
            1
        );
        assert!(
            chats
                .quick_commands(None, choose("check", "revive", Some(old)))
                .is_err()
        );
        Ok(())
    }
}
