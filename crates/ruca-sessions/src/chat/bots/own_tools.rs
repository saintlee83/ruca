//! The MCP servers an owner gives one bot, beside those its agent has already. Of a secret only
//! the name of the environment variable that holds it is saved.
use super::*;
use std::collections::HashSet;

pub(crate) mod launch;
mod sign_in;
#[cfg(test)]
pub(super) mod tests;

const NAME: usize = 64;
const TEXT: usize = 4096;
const ROWS: usize = 64;
/// Claude keeps these names for itself and starts without a server that has one.
const CLAUDE_OWN: [&str; 3] = ["claude-in-chrome", "computer-use", "workspace"];

/// A header, or a variable of the server's own, and the environment variable its value is in.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct Secret {
    pub key: String,
    pub variable: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Server {
    Url {
        url: String,
        headers: Vec<Secret>,
    },
    Command {
        command: String,
        args: Vec<String>,
        env: Vec<Secret>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub server: Server,
}

/// Whether Ruca can give `provider` servers for one turn without writing to a settings file.
pub fn supported(provider: Provider) -> bool {
    provider != Provider::Unsupported
}

pub(in crate::chat) fn schema(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_tools(
            bot TEXT NOT NULL, name TEXT NOT NULL, server TEXT NOT NULL, PRIMARY KEY(bot,name));
         CREATE TRIGGER IF NOT EXISTS bot_tools_removed AFTER DELETE ON bots
            BEGIN DELETE FROM bot_tools WHERE bot=OLD.id; END;",
    )
    .map_err(db_err)
}

fn is_header(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&b))
}

impl Tool {
    /// Why it cannot be saved, in Orca's words.
    pub fn problem(&self) -> Option<&'static str> {
        const INVALID: &str = "Enter a valid server name and URL or executable.";
        let named = self.name.len() <= NAME
            && self.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && (self.name.bytes()).all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b));
        if !named {
            return Some(INVALID);
        }
        if CLAUDE_OWN.contains(&self.name.as_str()) {
            return Some("Claude keeps this name for itself. Choose another name.");
        }
        let text = |text: &str| text.len() <= TEXT && !text.contains('\0');
        let (rows, remote) = match &self.server {
            Server::Url { url, headers } => {
                let plain =
                    url.len() <= 2048 && !url.contains(|c: char| c.is_control() || c == ' ');
                let parsed = url::Url::parse(url).ok().filter(|url| {
                    matches!(url.scheme(), "http" | "https")
                        && url.username().is_empty()
                        && url.password().is_none()
                });
                if !plain || parsed.is_none() {
                    return Some("Use an HTTP or HTTPS URL without embedded credentials");
                }
                (headers, true)
            }
            Server::Command { command, args, env } => {
                let one = !command.is_empty()
                    && command.len() <= 1024
                    && command.trim() == command
                    && !command.contains(char::is_control);
                if !one || args.len() > ROWS || !args.iter().all(|arg| text(arg)) {
                    return Some(INVALID);
                }
                (env, false)
            }
        };
        let mut keys = HashSet::new();
        let any_case = remote || cfg!(windows);
        if !rows.iter().all(|row| {
            keys.insert(match any_case {
                true => row.key.to_lowercase(),
                false => row.key.clone(),
            })
        }) {
            return Some("Each header or environment name must be unique.");
        }
        let valid = |row: &Secret| {
            shell_env::is_name(&row.variable)
                && match remote {
                    true => is_header(&row.key),
                    false => shell_env::is_name(&row.key),
                }
        };
        (rows.len() > ROWS || !rows.iter().all(valid)).then_some(
            "Enter a valid name and environment variable for every row, or remove the row.",
        )
    }

    /// The environment variables its values are in.
    pub fn variables(&self) -> impl Iterator<Item = &str> {
        let (Server::Url { headers: rows, .. } | Server::Command { env: rows, .. }) = &self.server;
        rows.iter().map(|row| row.variable.as_str())
    }
}

fn read(db: &Connection, sql: &str, params: impl rusqlite::Params) -> io::Result<Vec<Tool>> {
    let mut query = db.prepare(sql).map_err(db_err)?;
    let rows = query
        .query_map(params, |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))
        .map_err(db_err)?;
    rows.map(|row| {
        let (name, server) = row.map_err(db_err)?;
        let server = serde_json::from_str(&server)?;
        Ok(Tool { name, server })
    })
    .collect()
}

impl Chats {
    pub fn bot_tools(&self, bot: Uuid) -> io::Result<Vec<Tool>> {
        read(
            &self.db,
            "SELECT name,server FROM bot_tools WHERE bot=? ORDER BY rowid",
            [bot.to_string()],
        )
    }

    /// Adds `tool`, or puts it in the place of `old`. The bot's next turns start with it.
    pub fn save_bot_tool(&self, bot: Uuid, old: Option<&Tool>, tool: &Tool) -> io::Result<()> {
        if let Some(problem) = tool.problem() {
            return Err(invalid(problem));
        }
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        self.bot(bot)?;
        let tools = self.bot_tools(bot)?;
        let same = |name: &str| old.is_some_and(|old| old.name == name);
        if tools.iter().any(|t| t.name == tool.name && !same(&t.name)) {
            return Err(invalid(&format!(
                "A tool named {} already exists. Choose another name.",
                tool.name
            )));
        }
        let server = serde_json::to_string(&tool.server)?;
        let bot = bot.to_string();
        match old {
            Some(old) if !tools.contains(old) => return Err(changed()),
            Some(old) => tx.execute(
                "UPDATE bot_tools SET name=?,server=? WHERE bot=? AND name=?",
                params![tool.name, server, bot, old.name],
            ),
            None => tx.execute(
                "INSERT INTO bot_tools(bot,name,server) VALUES(?,?,?)",
                params![bot, tool.name, server],
            ),
        }
        .map_err(db_err)?;
        tx.commit().map_err(db_err)
    }

    pub fn remove_bot_tool(&self, bot: Uuid, tool: &Tool) -> io::Result<()> {
        let gone = self
            .db
            .execute(
                "DELETE FROM bot_tools WHERE bot=? AND name=? AND server=?",
                params![
                    bot.to_string(),
                    tool.name,
                    serde_json::to_string(&tool.server)?
                ],
            )
            .map_err(db_err)?;
        (gone == 1).then_some(()).ok_or_else(changed)
    }

    /// The bot whose own tools and skills `turn` starts with. A task from another bot runs without
    /// what this bot's owner gives it, and a look around only reads, also when its chat goes on
    /// before the owner picks another permission mode.
    pub(super) fn lending_bot(&self, turn: Uuid) -> io::Result<Option<Uuid>> {
        self.lender(
            "SELECT chat FROM turns t WHERE session=?1
             AND NOT EXISTS(SELECT 1 FROM bot_handoffs h WHERE h.turn=t.number)",
            turn,
        )
    }

    /// The same for the next message its owner writes in `chat`.
    pub(super) fn lending_bot_of_chat(&self, chat: Uuid) -> io::Result<Option<Uuid>> {
        self.lender("SELECT ?1 AS chat", chat)
    }

    fn lender(&self, chat: &str, id: Uuid) -> io::Result<Option<Uuid>> {
        let bot = self.db.query_row(
            &format!(
                "SELECT b.id FROM ({chat}) c JOIN bots b ON b.id=(
                    SELECT bot FROM bot_work WHERE chat=c.chat UNION ALL SELECT bot FROM bot_threads WHERE chat=c.chat
                    UNION ALL SELECT bot FROM bot_group_chats WHERE chat=c.chat)
                 WHERE b.provider=(SELECT provider FROM chats WHERE id=c.chat)
                 AND NOT EXISTS(SELECT 1 FROM bot_look_chats l JOIN chat_options o ON o.chat=l.chat
                    WHERE l.chat=c.chat AND o.permission='ask')"
            ),
            [id.to_string()],
            |r| r.get::<_, String>(0),
        );
        bot.optional()
            .map_err(db_err)?
            .map(|id| id.parse().map_err(io::Error::other))
            .transpose()
    }

    /// The tools `turn` starts with.
    pub(in crate::chat) fn turn_tools(&self, turn: Uuid) -> io::Result<Vec<Tool>> {
        let bot = self.lending_bot(turn)?;
        bot.map_or(Ok(vec![]), |bot| self.bot_tools(bot))
    }
}

fn changed() -> io::Error {
    invalid("This tool changed meanwhile, so nothing was saved. Look at it again.")
}
